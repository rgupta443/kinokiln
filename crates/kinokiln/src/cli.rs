use std::io::IsTerminal;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::client::DaemonClient;
use crate::config::Config;
use crate::engines::{EngineSpec, Registry};
use crate::paths::Paths;

#[derive(Parser)]
#[command(
    name = "kinokiln",
    version,
    about = "Local AI film studio, driven by the AI you choose"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the daemon in the foreground.
    Serve,
    /// Run the MCP server on stdio (your AI app launches this).
    Mcp,
    /// Start the daemon in the background if it is not running.
    Start,
    /// Stop the daemon.
    Stop {
        /// Stop even if jobs are running or queued.
        #[arg(long)]
        force: bool,
    },
    /// Show daemon status.
    Status,
    /// Check the installation and report problems.
    Doctor,
    /// Set up or update everything Kinokiln needs: the Python environment and the models.
    Setup {
        /// Models to download without asking: `all` the suggested ones, `none`, or ids
        /// separated by commas.
        #[arg(long)]
        models: Option<String>,
        /// Also add the `kinokiln` command and connect the AI apps on this Mac. Asks which,
        /// unless they are named: `all`, `none`, or ids separated by commas (claude-code, codex,
        /// vscode, cursor, claude-desktop, lm-studio).
        #[arg(long, value_name = "APPS", num_args = 0..=1, default_missing_value = "ask",
              overrides_with = "connect")]
        connect: Option<String>,
        /// The same as `--connect claude-code`.
        #[arg(long, hide = true, conflicts_with = "connect")]
        claude: bool,
        /// Remove the command, the entries in AI apps and the skills, and do nothing else.
        #[arg(long, conflicts_with_all = ["connect", "claude", "models"])]
        disconnect: bool,
    },
    /// Download and install an engine's weights.
    Pull {
        /// Engine id (see `kinokiln doctor`).
        engine: String,
    },
    /// Generate one image end to end through the daemon and print where it went.
    Smoke {
        #[arg(long, default_value = "fake")]
        engine: String,
        #[arg(long, default_value = "a lighthouse on a cliff at dusk, cinematic")]
        prompt: String,
    },
}

pub fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    init_tracing(&cli.cmd);
    let paths = Paths::from_env();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        match cli.cmd {
            Cmd::Serve => crate::daemon::serve(paths).await,
            Cmd::Mcp => crate::mcp::serve_stdio(paths).await,
            Cmd::Start => {
                let c = DaemonClient::connect(&paths, true).await?;
                println!(
                    "Kinokiln daemon running: {} (pid {})",
                    c.gallery_url(),
                    c.info.pid
                );
                Ok(())
            }
            Cmd::Stop { force } => stop(&paths, force).await,
            Cmd::Status => {
                let c = DaemonClient::connect(&paths, false).await?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&c.get_value("/api/status").await?)?
                );
                Ok(())
            }
            Cmd::Doctor => doctor(&paths).await,
            Cmd::Setup {
                disconnect: true, ..
            } => crate::setup::disconnect(&paths).await,
            Cmd::Setup {
                models,
                connect,
                claude,
                ..
            } => {
                let connect = connect.or(claude.then(|| "claude-code".into()));
                setup(&paths, models.as_deref(), connect.as_deref()).await
            }
            Cmd::Pull { engine } => pull(&paths, &engine).await,
            Cmd::Smoke { engine, prompt } => smoke(&paths, &engine, &prompt).await,
        }
    })
}

fn init_tracing(cmd: &Cmd) {
    use tracing_subscriber::EnvFilter;
    let default = match cmd {
        Cmd::Serve => "info,worker=debug,rmcp=warn",
        _ => "warn",
    };
    let filter =
        EnvFilter::try_from_env("KINOKILN_LOG").unwrap_or_else(|_| EnvFilter::new(default));
    // stdout is the MCP wire in `kinokiln mcp`: logs must only ever go to stderr.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
}

async fn stop(paths: &Paths, force: bool) -> anyhow::Result<()> {
    let Some(c) = DaemonClient::existing(paths).await else {
        println!("Kinokiln daemon is not running.");
        return Ok(());
    };
    let path = if force {
        "/api/shutdown?force=true"
    } else {
        "/api/shutdown"
    };
    c.post_value(path, &json!({})).await?;
    c.wait_until_gone(Duration::from_secs(20)).await;
    println!("Kinokiln daemon stopped.");
    Ok(())
}

/// Engines that need their own environment (`env` in the manifest), by name.
fn separate_envs(paths: &Paths) -> Vec<String> {
    let mut envs: Vec<String> = Registry::load(&paths.manifests_dir())
        .map(|r| r.all().iter().filter_map(|s| s.env.clone()).collect())
        .unwrap_or_default();
    envs.sort();
    envs.dedup();
    envs
}

async fn setup(paths: &Paths, models: Option<&str>, connect: Option<&str>) -> anyhow::Result<()> {
    let cfg = Config::load_or_init(&paths.config())?;
    let mut projects = vec![(None, paths.engines_dir())];
    // The others are created with the first engine that needs them; here they are updated.
    for env in separate_envs(paths) {
        if paths.env_python(Some(&env)).exists() {
            projects.push((Some(env.clone()), paths.env_project(Some(&env))));
        }
    }
    for (env, project) in projects {
        let status = tokio::process::Command::new(crate::video::tool(&cfg.uv))
            .args(["sync", "--project"])
            .arg(&project)
            .status()
            .await
            .context("running uv (install it with `brew install uv`)")?;
        if !status.success() {
            bail!("uv sync failed for {}", project.display());
        }
        println!(
            "Worker environment ready: {}",
            paths.env_python(env.as_deref()).display()
        );
    }
    if let Some(apps) = connect {
        crate::setup::connect(paths, Some(apps).filter(|a| *a != "ask")).await?;
    }
    let ids = crate::setup::choose_models(paths, &cfg, models)?;
    crate::setup::check_space(paths, &ids)?;
    if !ids.is_empty() {
        let c = DaemonClient::connect(paths, true).await?;
        println!("\nWatch the progress in your browser: {}", c.gallery_url());
    }
    for id in &ids {
        println!("\nInstalling {id}");
        pull(paths, id).await?;
    }
    Ok(())
}

async fn doctor(paths: &Paths) -> anyhow::Result<()> {
    let cfg = Config::load_or_init(&paths.config())?;
    let mut problems = 0;
    let mut check = |ok: bool, what: String| {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            problems += 1;
        }
    };
    println!("home   {}", paths.home.display());
    println!("repo   {}", paths.repo.display());
    let uv = std::process::Command::new(crate::video::tool(&cfg.uv))
        .arg("--version")
        .output();
    check(
        uv.as_ref().is_ok_and(|o| o.status.success()),
        format!(
            "uv: {}",
            uv.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_else(|e| e.to_string())
        ),
    );
    check(
        paths.worker_python().exists(),
        format!(
            "worker environment: {} (run `kinokiln setup`)",
            paths.worker_python().display()
        ),
    );
    for env in separate_envs(paths) {
        let py = paths.env_python(Some(&env));
        println!(
            "{} environment {env}: {}",
            if py.exists() { "ok  " } else { "note" },
            if py.exists() {
                py.display().to_string()
            } else {
                "created when its engine is first installed".into()
            }
        );
    }
    let ffmpeg = std::process::Command::new(crate::video::tool("ffmpeg"))
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success());
    check(
        ffmpeg,
        if ffmpeg {
            "ffmpeg"
        } else {
            "ffmpeg: install it with `brew install ffmpeg`"
        }
        .into(),
    );
    // Only motion graphics need a browser, so a missing one is a note, not a failure.
    match (
        crate::motion::chrome::find(cfg.chrome.as_deref()),
        &cfg.chrome,
    ) {
        (Some(p), _) => println!("ok   browser for motion graphics: {}", p.display()),
        (None, Some(p)) => check(
            false,
            format!("browser for motion graphics: {p} (chrome in config.toml) does not exist"),
        ),
        (None, None) => println!(
            "note no browser for motion graphics (video_motion): install Chrome, Chromium, Edge \
             or Brave, or set chrome in config.toml"
        ),
    }
    if crate::video::tool("yt-dlp").is_absolute() {
        println!("ok   yt-dlp, to study reels and videos by their link");
    } else {
        println!(
            "note no yt-dlp: needed only to study a reel or video by its link (video_study); \
             install it with `brew install yt-dlp`"
        );
    }
    match crate::setup::connected().as_slice() {
        [] => println!(
            "note no AI app is connected: run `kinokiln setup --connect`, or use the chat in the studio page"
        ),
        apps => println!("ok   connected to {}", apps.join(", ")),
    }
    match Registry::load(&paths.manifests_dir()) {
        Ok(reg) => {
            check(
                !reg.all().is_empty(),
                format!("{} engine manifests", reg.all().len()),
            );
            print_models(&reg, paths, &cfg);
        }
        Err(e) => check(false, format!("engine manifests: {e:#}")),
    }
    let token = crate::paths::HfToken::detect();
    println!(
        "{} Hugging Face token (this shell): {}",
        if token == crate::paths::HfToken::None {
            "warn"
        } else {
            "ok  "
        },
        token.describe()
    );
    match DaemonClient::existing(paths).await {
        Some(c) => check(
            true,
            format!(
                "daemon running at {} (v{})",
                c.gallery_url(),
                c.info.version
            ),
        ),
        None => println!("     daemon not running (starts automatically on first use)"),
    }
    println!(
        "     memory: up to {:.0} GB for models, {:.0} GB kept free for other apps, idle unload \
         after {} s ({} s under memory pressure)",
        cfg.memory_budget_gb, cfg.memory_reserve_gb, cfg.idle_ttl_s, cfg.pressure_idle_ttl_s
    );
    if let Some(m) = crate::sysmem::Probe::system(&crate::sysmem::Os) {
        let budget = crate::daemon::memory::budget_gb(&cfg, Some(&m), 0.0);
        println!(
            "     this Mac: {:.1} GB unified memory ({:.0} GiB), {:.1} GB available now, pressure \
             {}, {:.1} GB swap in use",
            m.total_gb,
            m.total_gb * 1e9 / (1u64 << 30) as f64,
            m.available_gb,
            m.pressure.as_str(),
            m.swap_used_gb
        );
        if let Ok(reg) = Registry::load(&paths.manifests_dir()) {
            let tight: Vec<String> = reg
                .all()
                .iter()
                .filter(|s| !s.hidden && reg.is_installed(s, paths) && s.peak_memory_gb > budget)
                .map(|s| format!("{} (~{:.0} GB)", s.id, s.peak_memory_gb))
                .collect();
            if !tight.is_empty() {
                println!(
                    "note right now only {budget:.1} GB can be used without squeezing other apps; \
                     these will run under memory pressure until some are closed: {}",
                    tight.join(", ")
                );
            }
        }
    }
    if problems > 0 {
        bail!("{problems} problem(s) found");
    }
    Ok(())
}

/// The installed models, then the ones that could be added. A model that is not installed is a
/// choice, not a problem, so it says what it would add and how to get it.
fn print_models(reg: &Registry, paths: &Paths, cfg: &Config) {
    let total_gb = crate::sysmem::Probe::system(&crate::sysmem::Os).map_or(0.0, |m| m.total_gb);
    let suggested = crate::setup::suggest(reg, total_gb, cfg);
    let (installed, others): (Vec<_>, Vec<_>) = reg
        .all()
        .iter()
        .filter(|s| !s.hidden)
        .partition(|s| reg.is_installed(s, paths));
    let (first, optional): (Vec<_>, Vec<_>) = others
        .into_iter()
        .partition(|s| suggested.iter().any(|o| o.id == s.id));
    let licence = |s: &EngineSpec| match s.commercial_ok {
        true => s.license.clone(),
        false => format!("{} (non-commercial)", s.license),
    };
    println!("\nModels installed: {}", installed.len());
    for s in installed {
        println!("  {:<16} {:<34} {}", s.id, s.name, licence(s));
    }
    for (title, models) in [
        ("Suggested for this Mac, not installed yet", first),
        ("Optional, not installed", optional),
    ] {
        if models.is_empty() {
            continue;
        }
        println!("\n{title} (add one with `kinokiln pull <name>`):");
        for s in models {
            println!(
                "  {:<16} {:<34} {:>5.1} GB  {}",
                s.id,
                s.name,
                s.download_gb(),
                licence(s)
            );
        }
    }
    println!();
}

async fn pull(paths: &Paths, engine: &str) -> anyhow::Result<()> {
    let c = DaemonClient::connect(paths, true).await?;
    let v = c
        .post_value(
            "/api/jobs",
            &json!({ "kind": "engine.pull", "engine": engine }),
        )
        .await?;
    let id = v["job"]["id"].as_str().context("no job id")?.to_string();
    let job = follow(&c, &id).await?;
    println!(
        "{engine} installed in {:.0}s",
        job["run_s"].as_f64().unwrap_or(0.0)
    );
    Ok(())
}

/// Print stage changes until the job finishes; error unless it succeeded.
async fn follow(c: &DaemonClient, id: &str) -> anyhow::Result<Value> {
    let mut last = String::new();
    loop {
        let v = c.get_value(&format!("/api/jobs/{id}")).await?;
        let job = v["job"].clone();
        let status = job["status"].as_str().unwrap_or("?").to_string();
        let line = format!("{status} {}", job["stage"].as_str().unwrap_or(""));
        if line != last {
            println!("  {line}");
            last = line;
        }
        match status.as_str() {
            "succeeded" => return Ok(job),
            "failed" | "cancelled" | "interrupted" => {
                bail!("job {status}: {}", job["error"].as_str().unwrap_or(""))
            }
            _ => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

async fn smoke(paths: &Paths, engine: &str, prompt: &str) -> anyhow::Result<()> {
    let c = DaemonClient::connect(paths, true).await?;
    let started = std::time::Instant::now();
    let v = c
        .post_value(
            "/api/jobs",
            &json!({
                "kind": "image.generate",
                "engine": engine,
                "params": { "prompt": prompt, "aspect": "16:9", "seed": 42 },
            }),
        )
        .await?;
    let id = v["job"]["id"].as_str().context("no job id")?.to_string();
    println!("submitted {id} to {engine}");
    let mut last = String::new();
    loop {
        let v = c.get_value(&format!("/api/jobs/{id}")).await?;
        let job = &v["job"];
        let status = job["status"].as_str().unwrap_or("?");
        let line = format!("{status} {}", job["stage"].as_str().unwrap_or(""));
        if line != last {
            println!("  {line}");
            last = line;
        }
        match status {
            "succeeded" => {
                let asset: &Value = &job["assets"][0];
                println!(
                    "ok in {:.1}s: {}\n  gallery: {}",
                    started.elapsed().as_secs_f64(),
                    asset["path"].as_str().unwrap_or("?"),
                    c.gallery_url()
                );
                return Ok(());
            }
            "failed" | "cancelled" | "interrupted" => {
                bail!("job {status}: {}", job["error"].as_str().unwrap_or(""))
            }
            _ => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}
