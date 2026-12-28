//! SQLite persistence. The daemon is the only writer; WAL mode keeps reads cheap.
//!
//! Calls are short and synchronous behind a mutex. That is fine for a single-user local
//! database; nothing here is on a hot loop.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;

use crate::models::{
    Asset, Character, InputRef, Job, JobStatus, LibraryCounts, Lineage, Project, TagCount,
};
use crate::util::now;

const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE jobs(
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  engine TEXT,
  status TEXT NOT NULL,
  priority INTEGER NOT NULL DEFAULT 0,
  request TEXT NOT NULL,
  params TEXT NOT NULL,
  inputs TEXT NOT NULL DEFAULT '[]',
  progress REAL NOT NULL DEFAULT 0,
  stage TEXT,
  error TEXT,
  created_at REAL NOT NULL,
  started_at REAL,
  finished_at REAL,
  load_s REAL,
  run_s REAL,
  peak_memory_gb REAL
);
CREATE INDEX jobs_by_status ON jobs(status, priority DESC, created_at);
CREATE INDEX jobs_by_created ON jobs(created_at DESC);

CREATE TABLE assets(
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  path TEXT NOT NULL,
  thumb TEXT,
  preview TEXT,
  sha256 TEXT NOT NULL,
  mime TEXT NOT NULL,
  width INTEGER,
  height INTEGER,
  duration_s REAL,
  job_id TEXT,
  origin TEXT NOT NULL,
  prompt TEXT,
  seed INTEGER,
  engine TEXT,
  license TEXT,
  commercial_ok INTEGER NOT NULL,
  title TEXT,
  tags TEXT NOT NULL DEFAULT '[]',
  rating INTEGER,
  character_id TEXT,
  project TEXT,
  meta TEXT NOT NULL DEFAULT '{}',
  created_at REAL NOT NULL,
  deleted_at REAL
);
CREATE INDEX assets_by_created ON assets(created_at DESC);
CREATE INDEX assets_by_sha ON assets(sha256);
CREATE INDEX assets_by_job ON assets(job_id);

CREATE TABLE asset_parents(
  child TEXT NOT NULL,
  parent TEXT NOT NULL,
  role TEXT NOT NULL,
  PRIMARY KEY(child, parent, role)
);
CREATE INDEX asset_parents_by_parent ON asset_parents(parent);

CREATE TABLE characters(
  id TEXT PRIMARY KEY,
  slug TEXT UNIQUE NOT NULL,
  name TEXT NOT NULL,
  trigger TEXT,
  data TEXT NOT NULL DEFAULT '{}',
  created_at REAL NOT NULL
);
"#,
    r#"
-- Characters were declared in v1 but never written; replace the table with the shape the
-- character feature uses (the full record lives in `data` as JSON).
DROP TABLE characters;
CREATE TABLE characters(
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  data TEXT NOT NULL,
  created_at REAL NOT NULL,
  updated_at REAL NOT NULL
);
CREATE INDEX assets_by_character ON assets(character_id);
"#,
    r#"
-- Results that are data rather than files (transcripts).
ALTER TABLE jobs ADD COLUMN result TEXT;
"#,
    r#"
-- Drafts: saved video_assemble timelines and their renders (the record is JSON in `data`).
CREATE TABLE projects(
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  data TEXT NOT NULL,
  created_at REAL NOT NULL,
  updated_at REAL NOT NULL
);
CREATE INDEX assets_by_project ON assets(project);
"#,
    r#"
-- What was made for a project, whether or not it ended up in it.
ALTER TABLE assets ADD COLUMN piece_of TEXT;
CREATE INDEX assets_by_whole ON assets(COALESCE(project, piece_of));
-- Until now only what a render used was known. Put what was left over with the project that
-- was being made at the time: from its first piece (at most 3 hours before the first
-- render) to its last render (at most 12 hours after it).
WITH RECURSIVE
  made(project, id) AS (
    SELECT project, id FROM assets WHERE project IS NOT NULL
    UNION SELECT made.project, p.parent FROM asset_parents p JOIN made ON p.child = made.id),
  renders AS (
    SELECT project, MIN(created_at) AS first, MAX(created_at) AS last
    FROM assets WHERE project IS NOT NULL GROUP BY project),
  span AS (
    SELECT r.project, MIN(a.created_at) AS start, MIN(r.last, r.first + 43200) AS stop
    FROM renders r JOIN made m ON m.project = r.project JOIN assets a ON a.id = m.id
    WHERE a.created_at > r.first - 10800 GROUP BY r.project)
UPDATE assets SET piece_of = (SELECT s.project FROM span s
    WHERE assets.created_at BETWEEN s.start AND s.stop ORDER BY s.start DESC LIMIT 1)
  WHERE origin = 'generated' AND project IS NULL AND COALESCE(rating, 0) = 0
    AND NOT EXISTS (SELECT 1 FROM asset_parents p WHERE p.parent = assets.id);
"#,
];

pub struct Store {
    conn: Mutex<Connection>,
}

#[derive(Debug, Default, Clone)]
pub struct AssetQuery {
    pub text: Option<String>,
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub job_id: Option<String>,
    pub limit: usize,
    pub include_deleted: bool,
    /// Only what is in the trash (wins over `include_deleted`).
    pub only_deleted: bool,
    /// Only assets rated at least this.
    pub min_rating: Option<i64>,
    /// Leave out ingredients: assets that something still in the library was made from
    /// (a clip in an edit, a start frame, a voice line, a reference image), the other takes
    /// of one, and of a project with a film everything but the newest render.
    pub finished: bool,
    /// Only finished films (see `IS_FILM`).
    pub films: bool,
    /// Only a project's renders and everything they were made from, other takes included.
    pub pieces_of: Option<String>,
    pub sort: AssetSort,
    pub offset: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetSort {
    #[default]
    Newest,
    Oldest,
    /// Best rated first, newest first within a rating.
    Rating,
}

/// True for an asset that a live asset was made from.
const IS_USED: &str = "EXISTS (SELECT 1 FROM asset_parents p JOIN assets c ON c.id = p.child \
    WHERE p.parent = assets.id AND c.deleted_at IS NULL)";

/// True for an asset of a project (a render, or made for it) that has a better claim to be
/// its result: an edit before motion graphics before anything else, then the newest. A second
/// or less is a still made as a video.
macro_rules! outdone {
    () => {
        "EXISTS (SELECT 1 FROM assets n \
          WHERE COALESCE(n.project, n.piece_of) = COALESCE(assets.project, assets.piece_of) \
          AND n.deleted_at IS NULL AND n.origin IN ('assembled', 'motion') \
          AND COALESCE(n.duration_s, 0) > 1 \
          AND (CASE n.origin WHEN 'assembled' THEN 2 ELSE 1 END, n.created_at, n.id) > \
            (CASE assets.origin WHEN 'assembled' THEN 2 WHEN 'motion' THEN 1 ELSE 0 END, \
             assets.created_at, assets.id))"
    };
}

/// True for a used asset. Also, unless someone starred it, for its other takes (generated
/// from the same words but not used) and for what a project's film has outdone.
const IS_INGREDIENT: &str = concat!(
    "(assets.id IN (SELECT p.parent FROM asset_parents p \
      JOIN assets c ON c.id = p.child WHERE c.deleted_at IS NULL) \
    OR (assets.origin = 'generated' AND COALESCE(assets.rating, 0) = 0 \
      AND (assets.kind, assets.prompt) IN (SELECT u.kind, u.prompt FROM assets u \
        JOIN asset_parents p ON p.parent = u.id JOIN assets c ON c.id = p.child \
        WHERE u.origin = 'generated' AND c.deleted_at IS NULL)) \
    OR (COALESCE(assets.rating, 0) = 0 AND ",
    outdone!(),
    "))"
);

/// True for a finished film: an edit or a motion graphics render that nothing else uses, and
/// of a project only the newest render. A second or less is a still made as a video.
const IS_FILM: &str = concat!(
    "(assets.origin IN ('assembled', 'motion') \
    AND COALESCE(assets.duration_s, 0) > 1 \
    AND NOT ",
    outdone!(),
    ")"
);

/// The renders of project ?13 and what was made for it, what those were made from (and that
/// from, and so on), and the other takes of those.
const PIECES: &str = "WITH RECURSIVE made(id) AS ( \
      SELECT id FROM assets WHERE COALESCE(project, piece_of) = ?13 \
      UNION SELECT p.parent FROM asset_parents p JOIN made ON p.child = made.id) \
    SELECT id FROM made UNION SELECT t.id FROM assets t WHERE t.origin = 'generated' \
      AND (t.kind, t.prompt) IN (SELECT m.kind, m.prompt FROM assets m \
        JOIN made ON made.id = m.id WHERE m.origin = 'generated')";

#[derive(Debug, Default, Clone)]
pub struct AssetUpdate {
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub rating: Option<i64>,
    pub deleted: Option<bool>,
}

const JOB_COLS: &str = "id, kind, engine, status, priority, request, params, inputs, progress, \
    stage, error, created_at, started_at, finished_at, load_s, run_s, peak_memory_gb, result";

const ASSET_COLS: &str = "id, kind, path, thumb, preview, sha256, mime, width, height, \
    duration_s, job_id, origin, prompt, seed, engine, license, commercial_ok, title, tags, \
    rating, character_id, project, meta, created_at, deleted_at, piece_of";

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> anyhow::Result<Self> {
        let store = Self {
            conn: Mutex::new(Connection::open_in_memory()?),
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)
                .with_context(|| format!("migration {}", i + 1))?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(())
    }

    // ---- jobs -----------------------------------------------------------------------

    pub fn insert_job(&self, job: &Job) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            &format!(
                "INSERT INTO jobs ({JOB_COLS}) VALUES \
                 (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"
            ),
            params![
                job.id,
                job.kind,
                job.engine,
                job.status.as_str(),
                job.priority,
                job.request.to_string(),
                job.params.to_string(),
                serde_json::to_string(&job.inputs)?,
                job.progress,
                job.stage,
                job.error,
                job.created_at,
                job.started_at,
                job.finished_at,
                job.load_s,
                job.run_s,
                job.peak_memory_gb,
                job.result.as_ref().map(Value::to_string),
            ],
        )?;
        Ok(())
    }

    /// A job with its output assets.
    pub fn get_job(&self, id: &str) -> anyhow::Result<Option<Job>> {
        let job = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                &format!("SELECT {JOB_COLS} FROM jobs WHERE id = ?1"),
                [id],
                job_from_row,
            )
            .optional()?
        };
        match job {
            Some(mut job) => {
                job.assets = self.job_assets(&job.id)?;
                Ok(Some(job))
            }
            None => Ok(None),
        }
    }

    pub fn list_jobs(
        &self,
        status: Option<JobStatus>,
        ids: Option<&[String]>,
        limit: usize,
    ) -> anyhow::Result<Vec<Job>> {
        let mut jobs = Vec::new();
        if let Some(ids) = ids {
            for id in ids {
                if let Some(job) = self.get_job(id)? {
                    jobs.push(job);
                }
            }
            return Ok(jobs);
        }
        {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(&format!(
                "SELECT {JOB_COLS} FROM jobs WHERE (?1 IS NULL OR status = ?1) \
                 ORDER BY created_at DESC LIMIT ?2"
            ))?;
            let rows = stmt.query_map(
                params![status.map(|s| s.as_str()), limit as i64],
                job_from_row,
            )?;
            for row in rows {
                jobs.push(row?);
            }
        }
        for job in &mut jobs {
            job.assets = self.job_assets(&job.id)?;
        }
        Ok(jobs)
    }

    /// The next job to run: highest priority first; among equals prefer an engine that is
    /// already loaded (avoids model thrash), then oldest.
    pub fn next_queued(&self, loaded: &[String]) -> anyhow::Result<Option<Job>> {
        let queued = self.list_jobs(Some(JobStatus::Queued), None, 500)?;
        let Some(top) = queued.iter().map(|j| j.priority).max() else {
            return Ok(None);
        };
        let mut candidates: Vec<Job> = queued.into_iter().filter(|j| j.priority == top).collect();
        candidates.sort_by(|a, b| a.created_at.total_cmp(&b.created_at));
        let warm = candidates
            .iter()
            .position(|j| j.engine.as_ref().is_some_and(|e| loaded.contains(e)));
        Ok(Some(candidates.swap_remove(warm.unwrap_or(0))))
    }

    /// Prompts of the jobs waiting for `engine`, in queue order, without repeats.
    pub fn upcoming_prompts(&self, engine: &str, limit: usize) -> anyhow::Result<Vec<String>> {
        let mut jobs = self.list_jobs(Some(JobStatus::Queued), None, 500)?;
        jobs.retain(|j| j.engine.as_deref() == Some(engine));
        jobs.sort_by(|a, b| {
            (b.priority.cmp(&a.priority)).then(a.created_at.total_cmp(&b.created_at))
        });
        let mut prompts: Vec<String> = Vec::new();
        for job in &jobs {
            if let Some(p) = job.params.get("prompt").and_then(Value::as_str)
                && !prompts.iter().any(|q| q == p)
            {
                prompts.push(p.to_string());
            }
        }
        prompts.truncate(limit);
        Ok(prompts)
    }

    pub fn count_queued(&self) -> anyhow::Result<usize> {
        let conn = self.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE status = 'queued'",
            [],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    pub fn set_status(&self, id: &str, status: JobStatus) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        let started = matches!(status, JobStatus::Loading | JobStatus::Running).then(now);
        conn.execute(
            "UPDATE jobs SET status = ?2, started_at = COALESCE(started_at, ?3) WHERE id = ?1",
            params![id, status.as_str(), started],
        )?;
        Ok(())
    }

    /// Atomically move a queued job to `loading`. False if it was cancelled meanwhile.
    pub fn claim(&self, id: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE jobs SET status = 'loading', started_at = ?2 WHERE id = ?1 AND status = 'queued'",
            params![id, now()],
        )?;
        Ok(n == 1)
    }

    pub fn set_progress(&self, id: &str, progress: f64, stage: Option<&str>) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE jobs SET progress = ?2, stage = ?3 WHERE id = ?1",
            params![id, progress.clamp(0.0, 1.0), stage],
        )?;
        Ok(())
    }

    pub fn set_load_time(&self, id: &str, load_s: f64) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE jobs SET load_s = ?2 WHERE id = ?1",
            params![id, load_s],
        )?;
        Ok(())
    }

    /// Record a job's data result (a transcript), as opposed to output files.
    pub fn set_job_result(&self, id: &str, result: &Value) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE jobs SET result = ?2 WHERE id = ?1",
            params![id, result.to_string()],
        )?;
        Ok(())
    }

    /// The newest transcription job of an asset that is finished or still to come:
    /// (job id, status, transcript if it succeeded). Failed attempts are skipped unless
    /// there is nothing else.
    pub fn transcript_of(
        &self,
        asset_id: &str,
    ) -> anyhow::Result<Option<(String, JobStatus, Option<Value>)>> {
        let conn = self.conn.lock().unwrap();
        let pattern = format!("%\"{asset_id}\"%");
        let mut stmt = conn.prepare(
            "SELECT id, status, result FROM jobs \
             WHERE kind = 'audio.transcribe' AND inputs LIKE ?1 \
             ORDER BY CASE status WHEN 'succeeded' THEN 0 WHEN 'failed' THEN 2 \
               WHEN 'cancelled' THEN 2 WHEN 'interrupted' THEN 2 ELSE 1 END, created_at DESC \
             LIMIT 1",
        )?;
        let row = stmt
            .query_row([pattern], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .optional()?;
        Ok(row.map(|(id, status, result)| {
            (
                id,
                JobStatus::parse(&status).unwrap_or(JobStatus::Failed),
                result.and_then(|r| serde_json::from_str(&r).ok()),
            )
        }))
    }

    pub fn finish_job(
        &self,
        id: &str,
        status: JobStatus,
        error: Option<&str>,
        run_s: Option<f64>,
        peak_memory_gb: Option<f64>,
    ) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE jobs SET status = ?2, error = ?3, run_s = COALESCE(?4, run_s), \
             peak_memory_gb = COALESCE(?5, peak_memory_gb), finished_at = ?6, \
             progress = CASE WHEN ?2 = 'succeeded' THEN 1.0 ELSE progress END, \
             stage = CASE WHEN ?2 = 'succeeded' THEN 'done' ELSE stage END \
             WHERE id = ?1",
            params![id, status.as_str(), error, run_s, peak_memory_gb, now()],
        )?;
        Ok(())
    }

    /// The highest peak memory among an engine's last 20 successful jobs: what the runner
    /// should expect the next one to need. Installs are left out (converting weights
    /// needs far more than generating).
    pub fn recent_peak_gb(&self, engine: &str) -> anyhow::Result<Option<f64>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT MAX(peak_memory_gb) FROM (SELECT peak_memory_gb FROM jobs              WHERE engine = ?1 AND status = 'succeeded' AND kind != 'engine.pull'              AND peak_memory_gb IS NOT NULL ORDER BY finished_at DESC LIMIT 20)",
            params![engine],
            |r| r.get(0),
        )?)
    }

    /// Cancel a job that has not started. Returns false if it is no longer queued.
    pub fn cancel_queued(&self, id: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE jobs SET status = 'cancelled', finished_at = ?2 \
             WHERE id = ?1 AND status = 'queued'",
            params![id, now()],
        )?;
        Ok(n == 1)
    }

    /// At daemon start, nothing can be running: mark leftovers as interrupted.
    pub fn interrupt_running(&self) -> anyhow::Result<usize> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "UPDATE jobs SET status = 'interrupted', finished_at = ?1, \
             error = 'the daemon stopped while this job was running' \
             WHERE status IN ('loading', 'running')",
            params![now()],
        )?)
    }

    // ---- assets ---------------------------------------------------------------------

    pub fn insert_asset(&self, asset: &Asset, parents: &[InputRef]) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            &format!(
                "INSERT INTO assets ({ASSET_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, \
                 ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)"
            ),
            params![
                asset.id,
                asset.kind,
                asset.path,
                asset.thumb,
                asset.preview,
                asset.sha256,
                asset.mime,
                asset.width,
                asset.height,
                asset.duration_s,
                asset.job_id,
                asset.origin,
                asset.prompt,
                asset.seed,
                asset.engine,
                asset.license,
                asset.commercial_ok,
                asset.title,
                serde_json::to_string(&asset.tags)?,
                asset.rating,
                asset.character_id,
                asset.project,
                asset.meta.to_string(),
                asset.created_at,
                asset.deleted_at,
                asset.piece_of,
            ],
        )?;
        for p in parents {
            tx.execute(
                "INSERT OR IGNORE INTO asset_parents (child, parent, role) VALUES (?1, ?2, ?3)",
                params![asset.id, p.asset_id, p.role],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_asset(&self, id: &str) -> anyhow::Result<Option<Asset>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {ASSET_COLS} FROM assets WHERE id = ?1"),
                [id],
                asset_from_row,
            )
            .optional()?)
    }

    /// The video fetched from a link, if it is still here.
    pub fn find_asset_by_link(&self, link: &str) -> anyhow::Result<Option<Asset>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {ASSET_COLS} FROM assets WHERE json_extract(meta, '$.link') = ?1 \
                     AND deleted_at IS NULL LIMIT 1"
                ),
                [link],
                asset_from_row,
            )
            .optional()?)
    }

    pub fn find_asset_by_sha(&self, sha256: &str) -> anyhow::Result<Option<Asset>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {ASSET_COLS} FROM assets WHERE sha256 = ?1 AND deleted_at IS NULL \
                     ORDER BY created_at LIMIT 1"
                ),
                [sha256],
                asset_from_row,
            )
            .optional()?)
    }

    pub fn job_assets(&self, job_id: &str) -> anyhow::Result<Vec<Asset>> {
        self.search_assets(&AssetQuery {
            job_id: Some(job_id.to_string()),
            limit: 100,
            ..Default::default()
        })
    }

    pub fn search_assets(&self, q: &AssetQuery) -> anyhow::Result<Vec<Asset>> {
        let conn = self.conn.lock().unwrap();
        let like = q.text.as_ref().map(|t| format!("%{t}%"));
        let tag = q
            .tag
            .as_ref()
            .map(|t| format!("%{}%", serde_json::json!(t)));
        let order = match q.sort {
            AssetSort::Newest => "created_at DESC",
            AssetSort::Oldest => "created_at ASC",
            AssetSort::Rating => "COALESCE(rating, 0) DESC, created_at DESC",
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT {ASSET_COLS} FROM assets WHERE \
             (?1 IS NULL OR prompt LIKE ?1 OR title LIKE ?1 OR tags LIKE ?1 OR id = ?6) \
             AND (?2 IS NULL OR kind = ?2) \
             AND (?3 IS NULL OR tags LIKE ?3) \
             AND (?4 IS NULL OR job_id = ?4) \
             AND (CASE WHEN ?8 THEN deleted_at IS NOT NULL ELSE ?5 OR deleted_at IS NULL END) \
             AND (?9 IS NULL OR COALESCE(rating, 0) >= ?9) \
             AND (NOT ?10 OR NOT {IS_INGREDIENT}) \
             AND (NOT ?12 OR ({IS_FILM} AND NOT {IS_USED})) \
             AND (?13 IS NULL OR id IN ({PIECES})) \
             ORDER BY {order} LIMIT ?7 OFFSET ?11"
        ))?;
        let rows = stmt.query_map(
            params![
                like,
                q.kind,
                tag,
                q.job_id,
                q.include_deleted,
                q.text,
                q.limit.max(1) as i64,
                q.only_deleted,
                q.min_rating,
                q.finished,
                q.offset as i64,
                q.films,
                q.pieces_of
            ],
            asset_from_row,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// How much is in each part of the library, for the gallery's navigation. With
    /// `finished`, ingredients are left out of the per-kind and starred counts.
    pub fn library_counts(&self, finished: bool) -> anyhow::Result<LibraryCounts> {
        let conn = self.conn.lock().unwrap();
        let mut counts = conn.query_row(
            &format!(
                "WITH a AS (SELECT kind, COALESCE(rating, 0) > 0 AS starred, \
                   deleted_at IS NOT NULL AS gone, {IS_INGREDIENT} AS used, \
                   {IS_FILM} AND NOT {IS_USED} AS film FROM assets) \
                 SELECT \
                   COALESCE(SUM(NOT gone AND (NOT ?1 OR NOT used)), 0), \
                   COALESCE(SUM(NOT gone AND (NOT ?1 OR NOT used) AND kind = 'image'), 0), \
                   COALESCE(SUM(NOT gone AND (NOT ?1 OR NOT used) AND kind = 'video'), 0), \
                   COALESCE(SUM(NOT gone AND (NOT ?1 OR NOT used) AND kind = 'audio'), 0), \
                   COALESCE(SUM(NOT gone AND (NOT ?1 OR NOT used) AND starred), 0), \
                   COALESCE(SUM(NOT gone AND used), 0), \
                   COALESCE(SUM(gone), 0), \
                   COALESCE(SUM(NOT gone AND film), 0) \
                 FROM a"
            ),
            [finished],
            |r| {
                Ok(LibraryCounts {
                    all: r.get(0)?,
                    image: r.get(1)?,
                    video: r.get(2)?,
                    audio: r.get(3)?,
                    starred: r.get(4)?,
                    ingredients: r.get(5)?,
                    trash: r.get(6)?,
                    films: r.get(7)?,
                    tags: vec![],
                })
            },
        )?;
        // Tags people gave; character: and project: tags have their own lists.
        let mut stmt = conn.prepare(
            "SELECT j.value, COUNT(*) FROM assets, json_each(assets.tags) j \
             WHERE assets.deleted_at IS NULL AND j.value NOT LIKE 'character:%' \
             AND j.value NOT LIKE 'project:%' GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT 100",
        )?;
        counts.tags = stmt
            .query_map([], |r| {
                Ok(TagCount {
                    tag: r.get(0)?,
                    count: r.get(1)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(counts)
    }

    pub fn update_asset(&self, id: &str, u: &AssetUpdate) -> anyhow::Result<Option<Asset>> {
        {
            let conn = self.conn.lock().unwrap();
            let tags = u.tags.as_ref().map(serde_json::to_string).transpose()?;
            let deleted_at = u.deleted.map(|d| d.then(now));
            conn.execute(
                "UPDATE assets SET title = COALESCE(?2, title), tags = COALESCE(?3, tags), \
                 rating = COALESCE(?4, rating), \
                 deleted_at = CASE WHEN ?5 THEN ?6 ELSE deleted_at END WHERE id = ?1",
                params![
                    id,
                    u.title,
                    tags,
                    u.rating,
                    deleted_at.is_some(),
                    deleted_at.flatten()
                ],
            )?;
        }
        self.get_asset(id)
    }

    /// Everything in the Trash, in the order it was put there.
    pub fn trashed_assets(&self) -> anyhow::Result<Vec<Asset>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ASSET_COLS} FROM assets WHERE deleted_at IS NOT NULL ORDER BY deleted_at"
        ))?;
        let rows = stmt.query_map([], asset_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forget trashed assets for good: their rows, and their lineage in both directions.
    /// Assets that are not in the Trash are left alone. Returns how many went.
    pub fn purge_assets(&self, ids: &[String]) -> anyhow::Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut gone = 0;
        for id in ids {
            let n = tx.execute(
                "DELETE FROM assets WHERE id = ?1 AND deleted_at IS NOT NULL",
                [id],
            )?;
            if n > 0 {
                tx.execute(
                    "DELETE FROM asset_parents WHERE child = ?1 OR parent = ?1",
                    [id],
                )?;
                gone += n;
            }
        }
        tx.commit()?;
        Ok(gone)
    }

    /// Set one key of an asset's `meta` (e.g. its transcript).
    pub fn set_asset_meta(&self, id: &str, key: &str, value: &Value) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE assets SET meta = json_set(COALESCE(meta, '{}'), '$.' || ?2, json(?3)) WHERE id = ?1",
            params![id, key, value.to_string()],
        )?;
        Ok(())
    }

    pub fn parents(&self, id: &str) -> anyhow::Result<Vec<Lineage>> {
        self.lineage(
            "SELECT parent, role FROM asset_parents WHERE child = ?1",
            id,
        )
    }

    pub fn children(&self, id: &str) -> anyhow::Result<Vec<Lineage>> {
        self.lineage(
            "SELECT child, role FROM asset_parents WHERE parent = ?1",
            id,
        )
    }

    // ---- characters -----------------------------------------------------------------

    /// Insert or replace a character (the caller has validated it).
    pub fn put_character(&self, c: &Character) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO characters(id, name, data, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, data = excluded.data,
               updated_at = excluded.updated_at",
            params![c.id, c.name, serde_json::to_string(c)?, c.created_at, c.updated_at],
        )?;
        Ok(())
    }

    pub fn get_character(&self, id: &str) -> anyhow::Result<Option<Character>> {
        let conn = self.conn.lock().unwrap();
        let data: Option<String> = conn
            .query_row("SELECT data FROM characters WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        data.map(|d| serde_json::from_str(&d).context("decoding character"))
            .transpose()
    }

    pub fn list_characters(&self) -> anyhow::Result<Vec<Character>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT data FROM characters ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for d in rows {
            out.push(serde_json::from_str(&d?).context("decoding character")?);
        }
        Ok(out)
    }

    /// Removes the character record; its generated images stay in the library.
    pub fn delete_character(&self, id: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("DELETE FROM characters WHERE id = ?1", [id])? > 0)
    }

    // ---- projects (drafts) -----------------------------------------------------------

    pub fn put_project(&self, p: &Project) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO projects(id, name, data, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, data = excluded.data,
               updated_at = excluded.updated_at",
            params![p.id, p.name, serde_json::to_string(p)?, p.created_at, p.updated_at],
        )?;
        Ok(())
    }

    pub fn get_project(&self, id: &str) -> anyhow::Result<Option<Project>> {
        let conn = self.conn.lock().unwrap();
        let data: Option<String> = conn
            .query_row("SELECT data FROM projects WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        data.map(|d| serde_json::from_str(&d).context("decoding project"))
            .transpose()
    }

    pub fn list_projects(&self) -> anyhow::Result<Vec<Project>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT data FROM projects ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for d in rows {
            out.push(serde_json::from_str(&d?).context("decoding project")?);
        }
        Ok(out)
    }

    /// Put with a project what `session` made for it without naming it: whatever it generated
    /// since the first piece of `render` that nothing uses, unless starred. Does nothing for a
    /// project that was named when its pieces were made: then the rest was for something else.
    pub fn claim_pieces(
        &self,
        project: &str,
        render: &str,
        session: &str,
    ) -> anyhow::Result<usize> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "WITH RECURSIVE made(id) AS (SELECT ?2 \
               UNION SELECT p.parent FROM asset_parents p JOIN made ON p.child = made.id), \
             mine AS (SELECT id FROM jobs WHERE json_extract(request, '$.session') = ?3) \
             UPDATE assets SET piece_of = ?1 \
             WHERE origin IN ('generated', 'transformed', 'motion') \
               AND project IS NULL AND piece_of IS NULL AND COALESCE(rating, 0) = 0 \
               AND job_id IN mine \
               AND NOT EXISTS (SELECT 1 FROM asset_parents p WHERE p.parent = assets.id) \
               AND created_at >= (SELECT MIN(a.created_at) FROM assets a \
                 WHERE a.id IN made AND a.id != ?2 AND a.job_id IN mine) \
               AND created_at <= (SELECT a.created_at FROM assets a WHERE a.id = ?2) \
               AND NOT EXISTS (SELECT 1 FROM jobs WHERE json_extract(request, '$.project') = ?1)",
            params![project, render, session],
        )?)
    }

    /// What was made for a project since a moment, and what is on its way: (job kind,
    /// finished assets, jobs waiting or running).
    pub fn project_work(&self, id: &str, since: f64) -> anyhow::Result<Vec<(String, u32, u32)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT kind, SUM(made), SUM(live) FROM (
               SELECT j.kind AS kind, 1 AS made, 0 AS live FROM assets a JOIN jobs j ON j.id = a.job_id
                 WHERE COALESCE(a.project, a.piece_of) = ?1 AND a.created_at >= ?2
               UNION ALL
               SELECT kind, 0, 1 FROM jobs WHERE status IN ('queued', 'loading', 'running')
                 AND COALESCE(json_extract(request, '$.project'), json_extract(request, '$.params.project')) = ?1)
             GROUP BY kind",
        )?;
        let rows = stmt.query_map(params![id, since], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Removes the project record; its renders stay in the library.
    pub fn delete_project(&self, id: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("DELETE FROM projects WHERE id = ?1", [id])? > 0)
    }

    /// Images generated with this character (not counting soft-deleted ones). Counted by
    /// tag, since `character_id` only holds the first character of a multi-character image.
    pub fn character_asset_count(&self, id: &str) -> anyhow::Result<usize> {
        let conn = self.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT count(*) FROM assets WHERE deleted_at IS NULL AND EXISTS \
               (SELECT 1 FROM json_each(assets.tags) WHERE json_each.value = ?1)",
            [format!("character:{id}")],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    fn lineage(&self, sql: &str, id: &str) -> anyhow::Result<Vec<Lineage>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([id], |r| {
            Ok(Lineage {
                asset_id: r.get(0)?,
                role: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn json_col(row: &Row, idx: usize) -> rusqlite::Result<Value> {
    let text: String = row.get(idx)?;
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn job_from_row(r: &Row) -> rusqlite::Result<Job> {
    let status: String = r.get(3)?;
    let inputs: String = r.get(7)?;
    Ok(Job {
        id: r.get(0)?,
        kind: r.get(1)?,
        engine: r.get(2)?,
        status: JobStatus::parse(&status).unwrap_or(JobStatus::Failed),
        priority: r.get(4)?,
        request: json_col(r, 5)?,
        params: json_col(r, 6)?,
        inputs: serde_json::from_str(&inputs).unwrap_or_default(),
        progress: r.get(8)?,
        stage: r.get(9)?,
        error: r.get(10)?,
        created_at: r.get(11)?,
        started_at: r.get(12)?,
        finished_at: r.get(13)?,
        load_s: r.get(14)?,
        run_s: r.get(15)?,
        peak_memory_gb: r.get(16)?,
        result: r
            .get::<_, Option<String>>(17)?
            .and_then(|t| serde_json::from_str(&t).ok()),
        assets: Vec::new(),
    })
}

fn asset_from_row(r: &Row) -> rusqlite::Result<Asset> {
    let tags: String = r.get(18)?;
    Ok(Asset {
        id: r.get(0)?,
        kind: r.get(1)?,
        path: r.get(2)?,
        thumb: r.get(3)?,
        preview: r.get(4)?,
        sha256: r.get(5)?,
        mime: r.get(6)?,
        width: r.get(7)?,
        height: r.get(8)?,
        duration_s: r.get(9)?,
        job_id: r.get(10)?,
        origin: r.get(11)?,
        prompt: r.get(12)?,
        seed: r.get(13)?,
        engine: r.get(14)?,
        license: r.get(15)?,
        commercial_ok: r.get(16)?,
        title: r.get(17)?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        rating: r.get(19)?,
        character_id: r.get(20)?,
        project: r.get(21)?,
        meta: json_col(r, 22)?,
        created_at: r.get(23)?,
        deleted_at: r.get(24)?,
        piece_of: r.get(25)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::{new_asset_id, new_job_id};
    use serde_json::json;

    pub fn job(engine: &str, priority: i64, created_at: f64) -> Job {
        Job {
            id: new_job_id(),
            kind: "image.generate".into(),
            engine: Some(engine.into()),
            status: JobStatus::Queued,
            priority,
            request: json!({"prompt": "x"}),
            params: json!({"prompt": "x", "seed": 1}),
            inputs: vec![],
            progress: 0.0,
            stage: None,
            error: None,
            created_at,
            started_at: None,
            finished_at: None,
            load_s: None,
            run_s: None,
            peak_memory_gb: None,
            result: None,
            assets: vec![],
        }
    }

    fn asset(job_id: Option<&str>, prompt: &str, tags: &[&str]) -> Asset {
        Asset {
            id: new_asset_id(),
            kind: "image".into(),
            path: "/tmp/x.png".into(),
            thumb: None,
            preview: None,
            sha256: "abc".into(),
            mime: "image/png".into(),
            width: Some(64),
            height: Some(64),
            duration_s: None,
            job_id: job_id.map(Into::into),
            origin: "generated".into(),
            prompt: Some(prompt.into()),
            seed: Some(7),
            engine: Some("fake".into()),
            license: Some("MIT".into()),
            commercial_ok: true,
            title: None,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            rating: None,
            character_id: None,
            project: None,
            meta: json!({}),
            created_at: now(),
            deleted_at: None,
            piece_of: None,
        }
    }

    #[test]
    fn library_views_filter_sort_page_and_count() {
        let s = Store::open_in_memory().unwrap();
        let mut made = Vec::new();
        for (i, (kind, tags)) in [
            ("image", vec!["ad"]),
            ("image", vec!["ad", "character:maya"]),
            ("video", vec![]),
            ("audio", vec![]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut a = asset(None, &format!("asset {i}"), &tags);
            a.kind = kind.into();
            a.created_at = 100.0 + i as f64;
            s.insert_asset(&a, &[]).unwrap();
            made.push(a.id);
        }
        // The video was made from the first image, which makes that image an ingredient.
        let mut edit = asset(None, "the edit", &["project:reel"]);
        edit.kind = "video".into();
        edit.created_at = 200.0;
        let clip = InputRef {
            asset_id: made[0].clone(),
            role: "init".into(),
        };
        s.insert_asset(&edit, &[clip]).unwrap();
        let rate = |id: &str, rating| {
            let u = AssetUpdate {
                rating: Some(rating),
                ..Default::default()
            };
            s.update_asset(id, &u).unwrap();
        };
        rate(&made[1], 5);
        rate(&made[3], 2);
        let trash = AssetUpdate {
            deleted: Some(true),
            ..Default::default()
        };
        s.update_asset(&made[2], &trash).unwrap();

        let ids = |q: AssetQuery| -> Vec<String> {
            let q = AssetQuery { limit: 10, ..q };
            let found = s.search_assets(&q).unwrap();
            found.into_iter().map(|a| a.id).collect()
        };
        let all = ids(AssetQuery::default());
        assert_eq!(
            all,
            [
                edit.id.as_str(),
                made[3].as_str(),
                made[1].as_str(),
                made[0].as_str()
            ],
            "newest first"
        );
        let oldest = AssetQuery {
            sort: AssetSort::Oldest,
            ..Default::default()
        };
        assert_eq!(ids(oldest)[0], made[0]);
        let best = AssetQuery {
            sort: AssetSort::Rating,
            ..Default::default()
        };
        assert_eq!(ids(best)[..2], [made[1].clone(), made[3].clone()]);
        let starred = AssetQuery {
            min_rating: Some(1),
            ..Default::default()
        };
        assert_eq!(ids(starred), [made[3].as_str(), made[1].as_str()]);
        let finished = AssetQuery {
            finished: true,
            ..Default::default()
        };
        assert_eq!(
            ids(finished),
            [edit.id.as_str(), made[3].as_str(), made[1].as_str()]
        );
        let trashed = AssetQuery {
            only_deleted: true,
            ..Default::default()
        };
        assert_eq!(ids(trashed), [made[2].as_str()]);
        let second_page = AssetQuery {
            offset: 2,
            ..Default::default()
        };
        assert_eq!(ids(second_page), [made[1].as_str(), made[0].as_str()]);

        let c = s.library_counts(false).unwrap();
        assert_eq!((c.all, c.image, c.video, c.audio), (4, 2, 1, 1));
        assert_eq!((c.starred, c.ingredients, c.trash), (2, 1, 1));
        let tags: Vec<_> = c.tags.iter().map(|t| (t.tag.as_str(), t.count)).collect();
        assert_eq!(
            tags,
            [("ad", 2)],
            "character and project tags are not listed"
        );
        let c = s.library_counts(true).unwrap();
        assert_eq!((c.all, c.image, c.ingredients), (3, 1, 1));

        // Films: the newest render of a project, not the older one, nor a clip or a still.
        let mut newer = asset(None, "the edit, again", &["project:reel"]);
        let mut frame = asset(None, "a still", &[]);
        let mut older = asset(None, "the first edit", &["project:reel"]);
        for (a, origin, project, secs, at) in [
            (&mut older, "assembled", Some("reel"), 12.0, 300.0),
            (&mut newer, "assembled", Some("reel"), 12.0, 301.0),
            (&mut frame, "motion", None, 0.1, 302.0),
        ] {
            a.kind = "video".into();
            a.origin = origin.into();
            a.project = project.map(Into::into);
            a.duration_s = Some(secs);
            a.created_at = at;
        }
        let mut take = asset(None, "asset 0", &[]); // the same words as the image in use
        take.created_at = 50.0;
        s.insert_asset(&take, &[]).unwrap();
        let clip = InputRef {
            asset_id: made[0].clone(),
            role: "clip".into(),
        };
        s.insert_asset(&older, std::slice::from_ref(&clip)).unwrap();
        s.insert_asset(&newer, &[clip]).unwrap();
        s.insert_asset(&frame, &[]).unwrap();
        let films = AssetQuery {
            films: true,
            ..Default::default()
        };
        assert_eq!(ids(films.clone()), [newer.id.as_str()]);
        assert_eq!(s.library_counts(false).unwrap().films, 1);
        let pieces = AssetQuery {
            pieces_of: Some("reel".into()),
            ..Default::default()
        };
        assert_eq!(
            ids(pieces),
            [
                newer.id.as_str(),
                older.id.as_str(),
                made[0].as_str(),
                take.id.as_str()
            ],
            "the renders, what they used and its other take"
        );
        let finished = AssetQuery {
            finished: true,
            ..Default::default()
        };
        assert!(!ids(finished.clone()).contains(&take.id), "another take");
        rate(&take.id, 5);
        assert!(ids(finished).contains(&take.id), "starred, so kept in view");
        // With the newest render in the trash, the one before it is the film again.
        s.update_asset(&newer.id, &trash).unwrap();
        assert_eq!(ids(films), [older.id.as_str()]);
        for id in [&older.id, &frame.id, &take.id] {
            s.update_asset(id, &trash).unwrap();
        }

        // Once the edit is in the trash, the image it used is no longer an ingredient.
        s.update_asset(&edit.id, &trash).unwrap();
        assert_eq!(s.library_counts(true).unwrap().image, 2);
        assert_eq!(s.library_counts(false).unwrap().ingredients, 0);
        assert_eq!(
            Store::open_in_memory()
                .unwrap()
                .library_counts(false)
                .unwrap()
                .all,
            0
        );
    }

    #[test]
    fn job_roundtrip_and_lifecycle() {
        let s = Store::open_in_memory().unwrap();
        let j = job("fake", 0, 1.0);
        s.insert_job(&j).unwrap();
        s.set_status(&j.id, JobStatus::Running).unwrap();
        s.set_progress(&j.id, 0.5, Some("denoise 4/8")).unwrap();
        let got = s.get_job(&j.id).unwrap().unwrap();
        assert_eq!(got.status, JobStatus::Running);
        assert!(got.started_at.is_some());
        assert_eq!(got.stage.as_deref(), Some("denoise 4/8"));
        s.finish_job(&j.id, JobStatus::Succeeded, None, Some(2.0), Some(1.5))
            .unwrap();
        let got = s.get_job(&j.id).unwrap().unwrap();
        assert_eq!(got.status, JobStatus::Succeeded);
        assert_eq!(got.progress, 1.0);
        assert_eq!(got.peak_memory_gb, Some(1.5));
    }

    #[test]
    fn recent_peak_is_the_highest_of_an_engines_successful_generations() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.recent_peak_gb("fake").unwrap(), None);
        let finish = |engine: &str, kind: &str, status: JobStatus, peak: Option<f64>| {
            let mut j = job(engine, 0, 1.0);
            j.kind = kind.into();
            s.insert_job(&j).unwrap();
            s.finish_job(&j.id, status, None, Some(1.0), peak).unwrap();
        };
        finish("fake", "image.generate", JobStatus::Succeeded, Some(11.5));
        finish("fake", "image.generate", JobStatus::Succeeded, Some(13.0));
        finish("fake", "image.generate", JobStatus::Succeeded, None);
        // Not this engine's generations: an install, a failure, another engine.
        finish("fake", "engine.pull", JobStatus::Succeeded, Some(30.0));
        finish("fake", "image.generate", JobStatus::Failed, Some(40.0));
        finish("other", "image.generate", JobStatus::Succeeded, Some(50.0));
        assert_eq!(s.recent_peak_gb("fake").unwrap(), Some(13.0));
    }

    #[test]
    fn upcoming_prompts_are_this_engines_in_queue_order() {
        let s = Store::open_in_memory().unwrap();
        for (engine, priority, at, prompt) in [
            ("ltx", 0, 2.0, "second"),
            ("ltx", 0, 1.0, "first"),
            ("ltx", 0, 3.0, "first"),
            ("other", 0, 0.5, "not mine"),
            ("ltx", 5, 4.0, "urgent"),
        ] {
            let mut j = job(engine, priority, at);
            j.params = serde_json::json!({ "prompt": prompt });
            s.insert_job(&j).unwrap();
        }
        assert_eq!(
            s.upcoming_prompts("ltx", 16).unwrap(),
            ["urgent", "first", "second"]
        );
        assert_eq!(s.upcoming_prompts("ltx", 1).unwrap(), ["urgent"]);
    }

    #[test]
    fn next_queued_prefers_priority_then_warm_engine_then_age() {
        let s = Store::open_in_memory().unwrap();
        let old_cold = job("cold", 0, 1.0);
        let new_warm = job("warm", 0, 2.0);
        s.insert_job(&old_cold).unwrap();
        s.insert_job(&new_warm).unwrap();
        assert_eq!(s.next_queued(&[]).unwrap().unwrap().id, old_cold.id);
        assert_eq!(
            s.next_queued(&["warm".into()]).unwrap().unwrap().id,
            new_warm.id
        );
        let urgent = job("cold", 5, 3.0);
        s.insert_job(&urgent).unwrap();
        assert_eq!(
            s.next_queued(&["warm".into()]).unwrap().unwrap().id,
            urgent.id
        );
    }

    #[test]
    fn cancel_and_interrupt() {
        let s = Store::open_in_memory().unwrap();
        let a = job("fake", 0, 1.0);
        let b = job("fake", 0, 2.0);
        s.insert_job(&a).unwrap();
        s.insert_job(&b).unwrap();
        assert!(s.cancel_queued(&a.id).unwrap());
        assert!(!s.cancel_queued(&a.id).unwrap());
        s.set_status(&b.id, JobStatus::Running).unwrap();
        assert_eq!(s.interrupt_running().unwrap(), 1);
        assert_eq!(
            s.get_job(&b.id).unwrap().unwrap().status,
            JobStatus::Interrupted
        );
    }

    #[test]
    fn purging_forgets_trashed_assets_and_their_lineage() {
        let s = Store::open_in_memory().unwrap();
        let frame = asset(None, "a start frame", &[]);
        s.insert_asset(&frame, &[]).unwrap();
        let clip = asset(None, "the clip made from it", &[]);
        let made_from = |a: &Asset| InputRef {
            asset_id: a.id.clone(),
            role: "init".into(),
        };
        s.insert_asset(&clip, &[made_from(&frame)]).unwrap();
        let cut = asset(None, "a cut of the clip", &[]);
        s.insert_asset(&cut, &[made_from(&clip)]).unwrap();
        let trash = AssetUpdate {
            deleted: Some(true),
            ..Default::default()
        };
        s.update_asset(&clip.id, &trash).unwrap();
        let in_trash = |s: &Store| {
            let trashed = s.trashed_assets().unwrap();
            trashed.into_iter().map(|a| a.id).collect::<Vec<_>>()
        };
        assert_eq!(in_trash(&s), [clip.id.as_str()]);

        // Only what is in the Trash goes, whatever is asked for.
        let all = [frame.id.clone(), clip.id.clone(), "a_missing".to_string()];
        assert_eq!(s.purge_assets(&all).unwrap(), 1);
        assert!(s.get_asset(&clip.id).unwrap().is_none());
        assert!(s.get_asset(&frame.id).unwrap().is_some());
        assert!(in_trash(&s).is_empty());
        // Both sides of its lineage forget it.
        assert!(s.children(&frame.id).unwrap().is_empty());
        assert!(s.parents(&cut.id).unwrap().is_empty());
        assert_eq!(s.purge_assets(&all).unwrap(), 0, "nothing left to purge");
    }

    #[test]
    fn assets_search_lineage_and_update() {
        let s = Store::open_in_memory().unwrap();
        let j = job("fake", 0, 1.0);
        s.insert_job(&j).unwrap();
        let parent = asset(None, "a red fox in snow", &["fox"]);
        s.insert_asset(&parent, &[]).unwrap();
        let child = asset(Some(&j.id), "make it night", &[]);
        s.insert_asset(
            &child,
            &[InputRef {
                asset_id: parent.id.clone(),
                role: "init".into(),
            }],
        )
        .unwrap();

        let q = |text: Option<&str>, tag: Option<&str>| {
            s.search_assets(&AssetQuery {
                text: text.map(Into::into),
                tag: tag.map(Into::into),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
        };
        assert_eq!(q(Some("fox"), None).len(), 1);
        assert_eq!(q(None, Some("fox")).len(), 1);
        assert_eq!(q(None, None).len(), 2);
        assert_eq!(s.get_job(&j.id).unwrap().unwrap().assets.len(), 1);
        assert_eq!(s.parents(&child.id).unwrap()[0].asset_id, parent.id);
        assert_eq!(s.children(&parent.id).unwrap()[0].asset_id, child.id);

        let updated = s
            .update_asset(
                &parent.id,
                &AssetUpdate {
                    title: Some("Fox".into()),
                    rating: Some(5),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(updated.title.as_deref(), Some("Fox"));
        assert_eq!(updated.tags, vec!["fox".to_string()]);

        s.update_asset(
            &parent.id,
            &AssetUpdate {
                deleted: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(q(None, None).len(), 1);
    }

    #[test]
    fn characters_round_trip_and_count_every_character_in_an_image() {
        use crate::models::{Character, CharacterRef};
        let s = Store::open_in_memory().unwrap();
        let c = Character {
            id: "maya".into(),
            name: "Maya".into(),
            description: "red hair".into(),
            refs: vec![CharacterRef {
                asset_id: "a_1".into(),
                label: Some("face".into()),
            }],
            lora: None,
            voice: None,
            tags: vec![],
            notes: None,
            created_at: 1.0,
            updated_at: 1.0,
        };
        s.put_character(&c).unwrap();
        assert_eq!(s.get_character("maya").unwrap(), Some(c.clone()));
        let mut c2 = c.clone();
        c2.id = "leo".into();
        c2.name = "Leo".into();
        c2.updated_at = 2.0;
        s.put_character(&c2).unwrap();
        let ids: Vec<String> = s
            .list_characters()
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["leo", "maya"], "most recently updated first");

        // A two-character image counts for both, though character_id names only the first.
        let mut a = asset(None, "Maya and Leo", &["character:maya", "character:leo"]);
        a.character_id = Some("maya".into());
        s.insert_asset(&a, &[]).unwrap();
        s.insert_asset(&asset(None, "Leo alone", &["character:leo"]), &[])
            .unwrap();
        assert_eq!(s.character_asset_count("maya").unwrap(), 1);
        assert_eq!(s.character_asset_count("leo").unwrap(), 2);
        assert_eq!(s.character_asset_count("mayan").unwrap(), 0);

        assert!(s.delete_character("maya").unwrap());
        assert!(!s.delete_character("maya").unwrap());
        assert_eq!(s.get_character("maya").unwrap(), None);
    }

    /// (id, origin, project, piece_of, created_at), each a video of 12 s unless generated.
    fn put(s: &Store, id: &str, origin: &str, whole: [Option<&str>; 2], at: f64, uses: &[&str]) {
        let mut a = asset(None, id, &[]);
        a.id = id.into();
        a.origin = origin.into();
        a.project = whole[0].map(Into::into);
        a.piece_of = whole[1].map(Into::into);
        a.duration_s = (origin != "generated").then_some(12.0);
        a.created_at = at;
        let parents: Vec<InputRef> = uses
            .iter()
            .map(|u| InputRef {
                asset_id: u.to_string(),
                role: "clip".into(),
            })
            .collect();
        s.insert_asset(&a, &parents).unwrap();
    }

    fn results(s: &Store) -> Vec<String> {
        let q = AssetQuery {
            finished: true,
            limit: 100,
            ..Default::default()
        };
        let found = s.search_assets(&q).unwrap();
        found.into_iter().map(|a| a.id).collect()
    }

    #[test]
    fn a_film_puts_the_pieces_of_its_project_away() {
        let s = Store::open_in_memory().unwrap();
        let piece = [None, Some("reel")];
        put(&s, "used", "generated", piece, 1.0, &[]);
        put(&s, "unused", "generated", piece, 2.0, &[]);
        put(&s, "starred", "generated", piece, 3.0, &[]);
        put(&s, "other", "generated", [None, None], 4.0, &[]);
        assert_eq!(
            results(&s),
            ["other", "starred", "unused", "used"],
            "a draft"
        );
        let star = AssetUpdate {
            rating: Some(4),
            ..Default::default()
        };
        s.update_asset("starred", &star).unwrap();

        // Motion graphics are its film until there is an edit.
        put(&s, "titles", "motion", piece, 5.0, &[]);
        assert_eq!(results(&s), ["titles", "other", "starred"]);
        put(&s, "v1", "assembled", [Some("reel"), None], 6.0, &["used"]);
        assert_eq!(results(&s), ["v1", "other", "starred"]);
        put(&s, "v2", "assembled", [Some("reel"), None], 7.0, &["used"]);
        put(&s, "late", "generated", piece, 8.0, &[]);
        assert_eq!(results(&s), ["v2", "other", "starred"]);
        assert_eq!(s.library_counts(true).unwrap().films, 1);

        let pieces = AssetQuery {
            pieces_of: Some("reel".into()),
            limit: 100,
            ..Default::default()
        };
        assert_eq!(
            s.search_assets(&pieces).unwrap().len(),
            7,
            "all but the other"
        );
    }

    #[test]
    fn an_older_library_gets_its_leftovers_put_with_their_projects() {
        let mut conn = Connection::open_in_memory().unwrap();
        let last = MIGRATIONS.len() - 1;
        for sql in &MIGRATIONS[..last] {
            conn.execute_batch(sql).unwrap();
        }
        let hour = 3600.0;
        for (id, origin, project, rating, at) in [
            ("before", "generated", None, 0, 9.0 * hour),
            ("used", "generated", None, 0, 10.0 * hour),
            ("unused", "generated", None, 0, 10.5 * hour),
            ("starred", "generated", None, 5, 10.6 * hour),
            ("v1", "assembled", Some("reel"), 0, 11.0 * hour),
            ("retake", "generated", None, 0, 12.0 * hour),
            ("v2", "assembled", Some("reel"), 0, 13.0 * hour),
            ("next day", "generated", None, 0, 35.0 * hour),
            ("v3", "assembled", Some("reel"), 0, 36.0 * hour),
        ] {
            conn.execute(
                "INSERT INTO assets(id, kind, path, sha256, mime, origin, commercial_ok, project, \
                 rating, created_at) VALUES (?1, 'video', '', '', '', ?2, 1, ?3, ?4, ?5)",
                params![id, origin, project, rating, at],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO asset_parents VALUES ('v1', 'used', 'clip')",
            [],
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute_batch(MIGRATIONS[last]).unwrap();
        tx.commit().unwrap();
        let mut stmt = conn
            .prepare("SELECT id FROM assets WHERE piece_of = 'reel' ORDER BY id")
            .unwrap();
        let got: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(got, ["retake", "unused"]);
    }
}
