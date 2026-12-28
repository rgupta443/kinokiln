//! The runner: one task that owns every engine worker and runs GPU jobs one at a time.
//!
//! - Picks the next job (priority, then an engine that is already loaded, then age).
//! - Keeps workers warm between jobs, and shuts down workers idle for longer than the TTL.
//! - Keeps memory free for the rest of the Mac (see `memory`): before each job it unloads
//!   least-recently-used workers until the job fits in what macOS has available beyond
//!   the reserve, and under memory pressure it gives idle models back early.
//! - Cancel is cooperative first (the worker checks between steps), then the worker's
//!   whole process group is killed after a grace period.
//! - The Mac is kept from idling to sleep from the first job until the queue is empty.
//! - A worker that dies mid-job fails only that job; the next job gets a fresh worker.

use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

use super::awake::Awake;
use super::protocol::{FromWorker, ToWorker, WorkerInput};
use super::{Shared, memory};
use crate::engines::EngineSpec;
use crate::library::Provenance;
use crate::models::{Job, JobStatus, LoadedEngine};
use crate::sysmem::Pressure;

const STDERR_TAIL: usize = 40;
const IDLE_POLL: Duration = Duration::from_secs(5);
/// How often a running job's memory is sampled and memory pressure is checked.
const MEMORY_TICK: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum Control {
    /// A job was queued.
    Wake,
    /// Cancel a job that is loading or running.
    Cancel(String),
    Shutdown,
}

struct Worker {
    engine: String,
    child: Child,
    pid: Option<u32>,
    stdin: ChildStdin,
    rx: mpsc::UnboundedReceiver<FromWorker>,
    last_used: Instant,
    /// This engine's idle TTL, when its manifest overrides the global one.
    idle_ttl: Option<Duration>,
    /// The most this worker is expected to need during a job: the manifest's estimate,
    /// raised by what its jobs were seen to use.
    peak_gb: f64,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl Worker {
    async fn send(&mut self, msg: &ToWorker) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        self.stdin.write_all(&line).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    fn tail(&self) -> String {
        let tail = self.stderr_tail.lock().unwrap();
        let lines: Vec<&str> = tail.iter().map(String::as_str).collect();
        lines[lines.len().saturating_sub(12)..].join("\n")
    }

    /// SIGKILL the worker's whole process group (it may have spawned helpers).
    async fn kill(mut self) {
        if let Some(pid) = self.pid {
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
    }

    /// Ask the worker to exit, then kill it if it does not.
    async fn shutdown(mut self) {
        let _ = self.send(&ToWorker::Shutdown).await;
        if tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .is_err()
        {
            self.kill().await;
        }
    }
}

enum Stop {
    Cancelled,
    Shutdown,
}

enum LoadOutcome {
    Ready,
    Failed(String),
    Stopped(Stop),
}

pub struct Runner {
    shared: Arc<Shared>,
    ctl: mpsc::UnboundedReceiver<Control>,
    workers: HashMap<String, Worker>,
    shutting_down: bool,
    /// Held from the first job until the queue is empty, so the Mac does not fall asleep
    /// between two jobs either.
    awake: Option<Awake>,
}

impl Runner {
    pub fn new(shared: Arc<Shared>, ctl: mpsc::UnboundedReceiver<Control>) -> Self {
        Self {
            shared,
            ctl,
            workers: HashMap::new(),
            shutting_down: false,
            awake: None,
        }
    }

    pub async fn run(mut self) {
        loop {
            let loaded: Vec<String> = self.workers.keys().cloned().collect();
            let next = self.shared.store.next_queued(&loaded);
            // The worker the next job needs is not idle, however long it has waited.
            let wanted = match &next {
                Ok(Some(job)) => job.engine.clone(),
                _ => None,
            };
            match &next {
                Ok(Some(_)) if self.awake.is_none() => self.awake = Awake::hold(),
                Ok(None) => self.awake = None,
                _ => {}
            }
            self.reap_idle(wanted.as_deref()).await;
            self.publish(None);
            if self.shutting_down {
                break;
            }
            match next {
                Ok(Some(job)) => self.run_job(job).await,
                Ok(None) => {
                    tokio::select! {
                        msg = self.ctl.recv() => match msg {
                            None | Some(Control::Shutdown) => self.shutting_down = true,
                            Some(Control::Wake) | Some(Control::Cancel(_)) => {}
                        },
                        _ = tokio::time::sleep(IDLE_POLL) => {}
                    }
                }
                Err(e) => {
                    tracing::error!("reading the queue failed: {e:#}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        for (_, w) in self.workers.drain() {
            w.shutdown().await;
        }
        self.publish(None);
        tracing::info!("runner stopped");
    }

    fn publish(&self, running: Option<&str>) {
        let mut rt = self.shared.runtime.write().unwrap();
        rt.running = running.map(str::to_string);
        rt.awake = self.awake.is_some();
        rt.loaded = self
            .workers
            .values()
            .map(|w| LoadedEngine {
                engine: w.engine.clone(),
                pid: w.pid,
                memory_gb: self.held_gb(w),
                peak_gb: w.peak_gb,
                busy: running.is_some() && rt.running_engine.as_deref() == Some(&w.engine),
                idle_s: w.last_used.elapsed().as_secs_f64(),
            })
            .collect();
    }

    /// What a worker holds right now: its measured footprint, or its expected peak when
    /// macOS will not say.
    fn held_gb(&self, w: &Worker) -> f64 {
        w.pid
            .and_then(|pid| self.shared.mem.footprint(pid))
            .map_or(w.peak_gb, |f| f.now_gb)
    }

    fn pressure(&self) -> Pressure {
        self.shared
            .mem
            .system()
            .map(|s| s.pressure)
            .unwrap_or_default()
    }

    /// Drop workers that died while idle, and shut down those idle past the TTL (which
    /// shortens while macOS is under memory pressure), except the one about to be used.
    async fn reap_idle(&mut self, wanted: Option<&str>) {
        let pressure = self.pressure();
        let mut to_stop = Vec::new();
        for (id, w) in self.workers.iter_mut() {
            loop {
                match w.rx.try_recv() {
                    Ok(FromWorker::Log { message, .. }) => {
                        tracing::info!(engine = %id, "{message}")
                    }
                    Ok(_) => {}
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        tracing::warn!(engine = %id, "idle worker exited:\n{}", w.tail());
                        to_stop.push((id.clone(), false));
                        break;
                    }
                }
            }
            let ttl = memory::idle_ttl(&self.shared.cfg, w.idle_ttl, pressure);
            let expired = w.last_used.elapsed() >= ttl && wanted != Some(id.as_str());
            if expired && !to_stop.iter().any(|(i, _)| i == id) {
                to_stop.push((id.clone(), true));
            }
        }
        for (id, graceful) in to_stop {
            if let Some(w) = self.workers.remove(&id) {
                tracing::info!(engine = %id, pressure = pressure.as_str(), "unloading worker");
                if graceful {
                    w.shutdown().await
                } else {
                    w.kill().await
                }
            }
        }
    }

    async fn run_job(&mut self, job: Job) {
        self.run_job_inner(&job).await;
        // Every exit path (including load failures and cancels) ends here.
        self.shared.runtime.write().unwrap().running_engine = None;
        let _ = std::fs::remove_dir_all(self.shared.paths.job_tmp(&job.id));
        self.publish(None);
    }

    async fn run_job_inner(&mut self, job: &Job) {
        let store = self.shared.store.clone();
        match store.claim(&job.id) {
            Ok(true) => {}
            Ok(false) => return, // cancelled between selection and claim
            Err(e) => {
                tracing::error!("claiming {}: {e:#}", job.id);
                return;
            }
        }
        self.shared.emit_job(&job.id);
        // Rendered here, with ffmpeg or a browser: no model worker.
        if matches!(
            job.kind.as_str(),
            "video.assemble" | "video.motion" | "video.study"
        ) {
            self.publish(Some(&job.id));
            let shared = self.shared.clone();
            let outcome = match job.kind.as_str() {
                "video.motion" => super::motion::run(&shared, job, &mut self.ctl).await,
                "video.study" => super::study::run(&shared, job, &mut self.ctl).await,
                _ => super::assemble::run(&shared, job, &mut self.ctl).await,
            };
            match outcome {
                super::assemble::Outcome::Done => {}
                super::assemble::Outcome::Failed(msg) => self.fail(&job.id, &msg),
                super::assemble::Outcome::Stopped(super::assemble::Stop::Cancelled) => {
                    self.stopped(&job.id, Stop::Cancelled)
                }
                super::assemble::Outcome::Stopped(super::assemble::Stop::Shutdown) => {
                    self.shutting_down = true;
                    self.stopped(&job.id, Stop::Shutdown)
                }
            }
            return;
        }
        let engine_id = job.engine.clone().unwrap_or_default();
        let Some(spec) = self.shared.registry.get(&engine_id).cloned() else {
            self.fail(&job.id, &format!("unknown engine {engine_id:?}"));
            return;
        };
        self.shared.runtime.write().unwrap().running_engine = Some(engine_id.clone());
        self.publish(Some(&job.id));

        let is_pull = job.kind == "engine.pull";
        if is_pull {
            // Installing converts full-precision weights, which needs far more memory than
            // inference: run it with nothing else loaded.
            let others: Vec<String> = self
                .workers
                .keys()
                .filter(|k| **k != engine_id)
                .cloned()
                .collect();
            for id in others {
                if let Some(w) = self.workers.remove(&id) {
                    tracing::info!(engine = %id, "unloading for an install");
                    w.shutdown().await;
                }
            }
        }
        // Also when the engine is already loaded: running takes it from what it holds idle
        // to its peak, and what the rest of the Mac uses has changed since it loaded.
        self.make_room(&spec).await;
        let fresh = !self.workers.contains_key(&spec.id);
        let load_started = Instant::now();
        match self.ensure_worker(&spec, &job.id).await {
            LoadOutcome::Ready => {}
            LoadOutcome::Failed(msg) => {
                self.fail(&job.id, &msg);
                return;
            }
            LoadOutcome::Stopped(stop) => {
                self.stopped(&job.id, stop);
                return;
            }
        }
        if fresh {
            let _ = store.set_load_time(&job.id, load_started.elapsed().as_secs_f64());
        }
        // ensure_worker may have spawned this worker or evicted others.
        self.publish(Some(&job.id));
        self.execute(job, &spec).await;
        if is_pull {
            // Start the next job from a clean process that loads the saved quantized model,
            // and hand the conversion's memory back to macOS.
            if let Some(w) = self.workers.remove(&engine_id) {
                w.shutdown().await;
            }
        } else if let Some(w) = self.workers.get_mut(&engine_id) {
            w.last_used = Instant::now();
        }
    }

    fn fail(&self, job_id: &str, msg: &str) {
        tracing::warn!(job = job_id, "failed: {msg}");
        let _ = self
            .shared
            .store
            .finish_job(job_id, JobStatus::Failed, Some(msg), None, None);
        self.shared.emit_job(job_id);
    }

    fn stopped(&self, job_id: &str, stop: Stop) {
        let (status, msg) = match stop {
            Stop::Cancelled => (JobStatus::Cancelled, "cancelled"),
            Stop::Shutdown => (JobStatus::Interrupted, "the daemon shut down"),
        };
        let _ = self
            .shared
            .store
            .finish_job(job_id, status, Some(msg), None, None);
        self.shared.emit_job(job_id);
    }

    /// Make sure a worker for `spec` is loaded.
    async fn ensure_worker(&mut self, spec: &EngineSpec, job_id: &str) -> LoadOutcome {
        if self.workers.contains_key(&spec.id) {
            return LoadOutcome::Ready;
        }
        self.stage(job_id, 0.0, "starting worker");
        if let Err(e) = self.ensure_env(spec, job_id).await {
            return LoadOutcome::Failed(format!("{e:#}"));
        }
        let mut worker = match self.spawn(spec) {
            Ok(w) => w,
            Err(e) => return LoadOutcome::Failed(format!("starting the worker failed: {e:#}")),
        };
        self.stage(job_id, 0.0, "loading model");
        loop {
            tokio::select! {
                msg = worker.rx.recv() => match msg {
                    Some(FromWorker::Ready { load_s, memory_gb }) => {
                        tracing::info!(engine = %spec.id, load_s, "worker ready");
                        if let Some(m) = memory_gb {
                            worker.peak_gb = worker.peak_gb.max(m);
                        }
                        self.workers.insert(spec.id.clone(), worker);
                        return LoadOutcome::Ready;
                    }
                    Some(FromWorker::Progress { stage, step, total, .. }) => {
                        let stage = stage.unwrap_or_else(|| "loading model".into());
                        self.stage(job_id, 0.0, &format!("{stage} ({step:.0}/{total:.0})"));
                    }
                    Some(FromWorker::Log { message, .. }) => tracing::info!(engine = %spec.id, "{message}"),
                    Some(FromWorker::Error { message, .. }) => {
                        worker.kill().await;
                        return LoadOutcome::Failed(format!("loading {} failed: {message}", spec.id));
                    }
                    Some(_) => {}
                    None => {
                        let tail = worker.tail();
                        worker.kill().await;
                        return LoadOutcome::Failed(format!(
                            "the {} worker exited while loading.\n{tail}", spec.id
                        ));
                    }
                },
                ctl = self.ctl.recv() => match ctl {
                    Some(Control::Cancel(id)) if id == job_id => {
                        worker.kill().await;
                        return LoadOutcome::Stopped(Stop::Cancelled);
                    }
                    None | Some(Control::Shutdown) => {
                        self.shutting_down = true;
                        worker.kill().await;
                        return LoadOutcome::Stopped(Stop::Shutdown);
                    }
                    Some(_) => {}
                },
            }
        }
    }

    /// The most a job on `spec` is expected to need: the manifest's estimate, raised by
    /// what its recent jobs really used (here and in earlier daemon runs).
    fn expected_peak_gb(&self, spec: &EngineSpec) -> f64 {
        let learned = self
            .shared
            .store
            .recent_peak_gb(&spec.id)
            .ok()
            .flatten()
            .unwrap_or(0.0);
        let loaded = self.workers.get(&spec.id).map_or(0.0, |w| w.peak_gb);
        spec.peak_memory_gb.max(learned).max(loaded)
    }

    /// Unload least-recently-used workers until a job on `spec` fits in the memory macOS
    /// has to spare. If it does not fit even alone it runs anyway (slowly, with macOS
    /// compressing or swapping): refusing would be worse.
    async fn make_room(&mut self, spec: &EngineSpec) {
        let peak = self.expected_peak_gb(spec);
        let sys = self.shared.mem.system();
        let held: f64 = self.workers.values().map(|w| self.held_gb(w)).sum();
        let budget = memory::budget_gb(&self.shared.cfg, sys.as_ref(), held);
        let mut others: Vec<&Worker> = self
            .workers
            .values()
            .filter(|w| w.engine != spec.id)
            .collect();
        others.sort_by_key(|w| w.last_used);
        let others: Vec<(String, f64)> = others
            .into_iter()
            .map(|w| (w.engine.clone(), self.held_gb(w)))
            .collect();
        for id in memory::evictions(budget, peak, &others) {
            tracing::info!(evict = %id, for_engine = %spec.id, peak, budget, "unloading to make room");
            if let Some(w) = self.workers.remove(&id) {
                w.shutdown().await;
            }
        }
        if peak > budget {
            tracing::warn!(
                engine = %spec.id,
                available = sys.map(|s| s.available_gb),
                "expects to peak at {peak:.1} GB with {budget:.1} GB to spare; running anyway"
            );
        }
    }

    /// While a job runs under memory pressure, unload the workers it is not using: they
    /// are the cheapest memory to give back, and reload when they are next needed.
    async fn relieve_pressure(&mut self, running: &str) {
        if self.workers.len() < 2 || self.pressure() == Pressure::Normal {
            return;
        }
        let idle: Vec<String> = self
            .workers
            .keys()
            .filter(|id| *id != running)
            .cloned()
            .collect();
        for id in idle {
            tracing::info!(engine = %id, running, "memory pressure: unloading idle worker");
            if let Some(w) = self.workers.remove(&id) {
                w.shutdown().await;
            }
        }
    }

    /// Create the engine's Python environment on first use.
    async fn ensure_env(&self, spec: &EngineSpec, job_id: &str) -> anyhow::Result<()> {
        let paths = &self.shared.paths;
        let env = spec.env.as_deref();
        if paths.env_python(env).exists() {
            return Ok(());
        }
        let project = paths.env_project(env);
        if !project.join("pyproject.toml").exists() {
            bail!(
                "engine {} names environment {:?}, but {} has no pyproject.toml",
                spec.id,
                env,
                project.display()
            );
        }
        self.stage(job_id, 0.0, "installing the engine's Python environment");
        tracing::info!(project = %project.display(), "creating a worker environment with uv sync");
        let out = Command::new(crate::video::tool(&self.shared.cfg.uv))
            .args(["sync", "--frozen", "--project"])
            .arg(&project)
            .output()
            .await
            .context("running `uv sync` (is uv installed?)")?;
        if !out.status.success() {
            bail!(
                "`uv sync` failed for {}:\n{}",
                project.display(),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }

    fn spawn(&self, spec: &EngineSpec) -> anyhow::Result<Worker> {
        let paths = &self.shared.paths;
        let python = paths.env_python(spec.env.as_deref());
        let mut cmd = Command::new(&python);
        cmd.args(["-m", "kinokiln_worker", "--engine", &spec.id, "--manifest"])
            .arg(&spec.manifest_path)
            .current_dir(paths.engines_dir())
            .env("KINOKILN_HOME", &paths.home)
            .env("HF_HOME", paths.hf_home())
            .env("PYTHONUNBUFFERED", "1")
            .env("TOKENIZERS_PARALLELISM", "false")
            .env(
                "KINOKILN_MLX_CACHE_GB",
                spec.mlx_cache_gb
                    .unwrap_or(self.shared.cfg.mlx_cache_gb)
                    .to_string(),
            );
        // HF_HOME above moves huggingface_hub's default token location; keep using the
        // user's `hf auth login` token. An HF_TOKEN env var is inherited and wins anyway.
        if let crate::paths::HfToken::File(f) = crate::paths::HfToken::detect() {
            cmd.env("HF_TOKEN_PATH", f);
        }
        if spec.env.is_some() {
            // A separate environment does not install kinokiln_worker itself.
            cmd.env("PYTHONPATH", paths.engines_dir().join("src"));
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("spawning {}", python.display()))?;
        let pid = child.id();
        let stdin = child.stdin.take().context("worker stdin")?;
        let stdout = child.stdout.take().context("worker stdout")?;
        let stderr = child.stderr.take().context("worker stderr")?;

        let (tx, rx) = mpsc::unbounded_channel();
        let engine = spec.id.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match serde_json::from_str::<FromWorker>(&line) {
                    Ok(msg) => {
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                    Err(e) => tracing::warn!(engine = %engine, "bad worker message ({e}): {line}"),
                }
            }
        });
        let tail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL)));
        let tail2 = tail.clone();
        let engine = spec.id.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "worker", engine = %engine, "{line}");
                let mut t = tail2.lock().unwrap();
                if t.len() == STDERR_TAIL {
                    t.pop_front();
                }
                t.push_back(line);
            }
        });
        Ok(Worker {
            engine: spec.id.clone(),
            child,
            pid,
            stdin,
            rx,
            last_used: Instant::now(),
            idle_ttl: spec.idle_ttl_s.map(Duration::from_secs),
            peak_gb: spec.peak_memory_gb,
            stderr_tail: tail,
        })
    }

    fn stage(&self, job_id: &str, progress: f64, stage: &str) {
        let _ = self
            .shared
            .store
            .set_progress(job_id, progress, Some(stage));
        self.shared.emit_job(job_id);
    }

    async fn execute(&mut self, job: &Job, spec: &EngineSpec) {
        let shared = self.shared.clone();
        let store = &shared.store;
        let out_dir = shared.paths.job_tmp(&job.id);
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            self.fail(&job.id, &format!("creating {}: {e}", out_dir.display()));
            return;
        }
        let inputs = match self.worker_inputs(job) {
            Ok(i) => i,
            Err(e) => {
                self.fail(&job.id, &format!("{e:#}"));
                return;
            }
        };
        let task = job
            .params
            .get("task")
            .and_then(Value::as_str)
            .unwrap_or("t2i")
            .to_string();
        let mut params = job.params.clone();
        if spec.has_feature("prompt_batch") {
            // Clips queued behind this one: the engine encodes their prompts in the same
            // pass. Only the worker sees this; the job keeps the parameters it was given.
            let upcoming = store.upcoming_prompts(&spec.id, 16).unwrap_or_default();
            if let Some(p) = params.as_object_mut() {
                p.insert("_upcoming_prompts".into(), serde_json::json!(upcoming));
            }
        }
        let run = ToWorker::Run {
            job_id: job.id.clone(),
            task,
            params,
            inputs,
            out_dir: out_dir.to_string_lossy().into_owned(),
        };
        let worker = self.workers.get_mut(&spec.id).expect("worker loaded");
        if let Err(e) = worker.send(&run).await {
            let w = self.workers.remove(&spec.id).unwrap();
            let tail = w.tail();
            w.kill().await;
            self.fail(
                &job.id,
                &format!("sending the job to the worker failed: {e}\n{tail}"),
            );
            return;
        }
        let _ = store.set_status(&job.id, JobStatus::Running);
        self.stage(&job.id, 0.0, "starting");

        let grace = Duration::from_secs(self.shared.cfg.cancel_grace_s);
        let mut deadline: Option<tokio::time::Instant> = None;
        let mut stop = Stop::Cancelled;
        let pid = self.workers.get(&spec.id).and_then(|w| w.pid);
        let footprint = |shared: &Shared| pid.and_then(|p| shared.mem.footprint(p));
        // The highest footprint seen during this job: the worker's own count leaves out
        // cached buffers and everything that is not MLX.
        let mut sampled_gb: f64 = 0.0;
        let mut tick = tokio::time::interval(MEMORY_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let worker = self.workers.get_mut(&spec.id).expect("worker loaded");
            let sleep_until = deadline
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
            tokio::select! {
                msg = worker.rx.recv() => match msg {
                    Some(FromWorker::Progress { step, total, stage, .. }) => {
                        let p = if total > 0.0 { step / total } else { 0.0 };
                        let stage = stage.unwrap_or_else(|| format!("step {step:.0}/{total:.0}"));
                        self.stage(&job.id, p, &stage);
                    }
                    Some(FromWorker::Result { outputs, run_s, peak_memory_gb, .. }) => {
                        if let Some(f) = footprint(&shared) {
                            sampled_gb = sampled_gb.max(f.now_gb);
                        }
                        let peak_memory_gb = match peak_memory_gb {
                            Some(reported) => Some(reported.max(sampled_gb)),
                            None => Some(sampled_gb).filter(|gb| *gb > 0.0),
                        };
                        if let Some(peak) = peak_memory_gb.filter(|_| job.kind != "engine.pull") {
                            worker.peak_gb = worker.peak_gb.max(peak);
                        }
                        let ingest = self.ingest_outputs(job, spec, outputs);
                        match ingest {
                            Ok(()) => {
                                let _ = store.finish_job(&job.id, JobStatus::Succeeded, None, Some(run_s), peak_memory_gb);
                                self.shared.emit_job(&job.id);
                            }
                            Err(e) => self.fail(&job.id, &format!("saving outputs failed: {e:#}")),
                        }
                        return;
                    }
                    Some(FromWorker::Error { message, cancelled, .. }) => {
                        if cancelled || deadline.is_some() {
                            self.stopped(&job.id, stop);
                        } else {
                            self.fail(&job.id, &message);
                        }
                        return;
                    }
                    Some(FromWorker::Log { message, .. }) => tracing::info!(engine = %spec.id, "{message}"),
                    Some(FromWorker::Ready { .. }) => {}
                    None => {
                        let w = self.workers.remove(&spec.id).unwrap();
                        let tail = w.tail();
                        w.kill().await;
                        if deadline.is_some() {
                            self.stopped(&job.id, stop);
                        } else {
                            self.fail(&job.id, &format!(
                                "the {} worker exited mid-job (crash or out of memory).\n{tail}", spec.id
                            ));
                        }
                        return;
                    }
                },
                ctl = self.ctl.recv(), if deadline.is_none() => {
                    let wanted = match ctl {
                        Some(Control::Cancel(id)) if id == job.id => Some(Stop::Cancelled),
                        None | Some(Control::Shutdown) => {
                            self.shutting_down = true;
                            Some(Stop::Shutdown)
                        }
                        Some(_) => None,
                    };
                    if let Some(s) = wanted {
                        stop = s;
                        let _ = worker.send(&ToWorker::Cancel { job_id: job.id.clone() }).await;
                        deadline = Some(tokio::time::Instant::now() + grace);
                        self.stage(&job.id, job.progress, "cancelling");
                    }
                },
                _ = tick.tick() => {
                    if let Some(f) = footprint(&shared) {
                        sampled_gb = sampled_gb.max(f.now_gb);
                    }
                    self.relieve_pressure(&spec.id).await;
                    self.publish(Some(&job.id));
                }
                _ = tokio::time::sleep_until(sleep_until), if deadline.is_some() => {
                    tracing::warn!(job = %job.id, "worker ignored cancel; killing it");
                    let w = self.workers.remove(&spec.id).unwrap();
                    w.kill().await;
                    self.stopped(&job.id, stop);
                    return;
                }
            }
        }
    }

    fn worker_inputs(&self, job: &Job) -> anyhow::Result<Vec<WorkerInput>> {
        job.inputs
            .iter()
            .map(|i| {
                let asset = self
                    .shared
                    .store
                    .get_asset(&i.asset_id)?
                    .with_context(|| format!("input asset {} not found", i.asset_id))?;
                Ok(WorkerInput {
                    path: asset.path,
                    role: i.role.clone(),
                })
            })
            .collect()
    }

    fn ingest_outputs(
        &self,
        job: &Job,
        spec: &EngineSpec,
        outputs: Vec<super::protocol::WorkerOutput>,
    ) -> anyhow::Result<()> {
        if job.kind == "engine.pull" {
            let marker = self
                .shared
                .paths
                .installed_markers()
                .join(format!("{}.json", spec.id));
            let body = serde_json::json!({
                "engine": spec.id,
                "installed_at": crate::util::now(),
                "weights": spec.weights,
            });
            std::fs::create_dir_all(self.shared.paths.installed_markers())?;
            std::fs::write(marker, serde_json::to_vec_pretty(&body)?)?;
            tracing::info!(engine = %spec.id, "engine installed");
            return Ok(());
        }
        if outputs.is_empty() {
            bail!("the engine returned no outputs");
        }
        let out_dir = self.shared.paths.job_tmp(&job.id).canonicalize()?;
        if job.kind == "audio.transcribe" {
            return self.save_transcript(job, &out_dir, &outputs[0]);
        }
        for out in outputs {
            let path = std::path::PathBuf::from(&out.path).canonicalize()?;
            if !path.starts_with(&out_dir) {
                bail!("worker output {} is outside the job directory", out.path);
            }
            let seed = out
                .meta
                .get("seed")
                .or_else(|| job.params.get("seed"))
                .and_then(Value::as_i64);
            let prompt = job
                .params
                .get("prompt")
                .or_else(|| job.params.get("instruction"))
                .or_else(|| job.params.get("text"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let characters: Vec<String> = job
                .params
                .get("characters")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let asset = self.shared.library.ingest(
                &path,
                false,
                Provenance {
                    job_id: Some(job.id.clone()),
                    origin: "generated".into(),
                    prompt,
                    seed,
                    engine: Some(spec.id.clone()),
                    license: Some(spec.license.clone()),
                    engine_commercial_ok: spec.commercial_ok,
                    parents: job.inputs.clone(),
                    tags: characters
                        .iter()
                        .map(|c| format!("character:{c}"))
                        .collect(),
                    character_id: characters.first().cloned(),
                    meta: with_license_conditions(out.meta, spec),
                    params: Some(job.params.clone()),
                    ..Default::default()
                },
            )?;
            self.shared.emit_asset(&asset);
        }
        Ok(())
    }
}

impl Runner {
    /// A transcript is data, not a file: it becomes the job's result and is remembered on
    /// the transcribed asset (without per-word timings, which stay on the job).
    fn save_transcript(
        &self,
        job: &Job,
        out_dir: &std::path::Path,
        out: &super::protocol::WorkerOutput,
    ) -> anyhow::Result<()> {
        let path = std::path::PathBuf::from(&out.path).canonicalize()?;
        if !path.starts_with(out_dir) {
            bail!("worker output {} is outside the job directory", out.path);
        }
        let mut result: Value =
            serde_json::from_slice(&std::fs::read(&path)?).context("reading the transcript")?;
        if let (Some(obj), Some(meta)) = (result.as_object_mut(), out.meta.as_object()) {
            for (k, v) in meta {
                obj.entry(k.clone()).or_insert(v.clone());
            }
        }
        self.shared.store.set_job_result(&job.id, &result)?;
        if let Some(src) = job.inputs.iter().find(|i| i.role == "init") {
            let mut brief = result.clone();
            if let Some(segs) = brief.get_mut("segments").and_then(Value::as_array_mut) {
                for s in segs {
                    if let Some(o) = s.as_object_mut() {
                        o.remove("words");
                    }
                }
            }
            self.shared
                .store
                .set_asset_meta(&src.asset_id, "transcript", &brief)?;
        }
        Ok(())
    }
}

/// Copy an engine's licence conditions onto the asset, so they travel with the file.
fn with_license_conditions(meta: Value, spec: &EngineSpec) -> Value {
    let Some(cond) = &spec.license_conditions else {
        return meta;
    };
    let mut meta = if meta.is_object() {
        meta
    } else {
        serde_json::json!({})
    };
    meta["license_conditions"] = Value::String(cond.clone());
    meta
}
