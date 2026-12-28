//! Filesystem layout.
//!
//! Two roots:
//! - the **home** (`KINOKILN_HOME`, default `~/Kinokiln`): database, assets, weights, runtime
//!   files. Never inside the git repo.
//! - the **repo** (`KINOKILN_REPO`, default: the checkout or installation the binary is in):
//!   engine manifests, the Python worker project, shipped presets.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub repo: PathBuf,
}

impl Paths {
    pub fn from_env() -> Self {
        let home = std::env::var_os("KINOKILN_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| user_home().join("Kinokiln"));
        Self::new(home, repo_root())
    }

    pub fn new(home: impl Into<PathBuf>, repo: impl Into<PathBuf>) -> Self {
        Self {
            home: home.into(),
            repo: repo.into(),
        }
    }

    pub fn db(&self) -> PathBuf {
        self.home.join("kinokiln.db")
    }
    pub fn config(&self) -> PathBuf {
        self.home.join("config.toml")
    }
    pub fn assets(&self) -> PathBuf {
        self.home.join("assets")
    }
    pub fn thumbs(&self) -> PathBuf {
        self.home.join("thumbs")
    }
    pub fn previews(&self) -> PathBuf {
        self.home.join("previews")
    }
    /// The chat's provider, model and keys.
    pub fn chat_settings(&self) -> PathBuf {
        self.home.join("chat.json")
    }
    /// What the chat has spent, and the credit the person entered.
    pub fn chat_spending(&self) -> PathBuf {
        self.home.join("chat-spending.json")
    }
    pub fn chats(&self) -> PathBuf {
        self.home.join("chats")
    }
    /// Motion graphics scenes written by the chat.
    pub fn scenes(&self) -> PathBuf {
        self.home.join("scenes")
    }
    pub fn tmp(&self) -> PathBuf {
        self.home.join("tmp")
    }
    pub fn job_tmp(&self, job_id: &str) -> PathBuf {
        self.tmp().join(job_id)
    }
    pub fn run_dir(&self) -> PathBuf {
        self.home.join("run")
    }
    pub fn daemon_json(&self) -> PathBuf {
        self.run_dir().join("daemon.json")
    }
    pub fn daemon_lock(&self) -> PathBuf {
        self.run_dir().join("daemon.lock")
    }
    pub fn logs(&self) -> PathBuf {
        self.home.join("logs")
    }
    pub fn daemon_log(&self) -> PathBuf {
        self.logs().join("daemon.log")
    }
    pub fn models(&self) -> PathBuf {
        self.home.join("models")
    }
    /// `HF_HOME` for workers, so weights live under the Kinokiln home.
    pub fn hf_home(&self) -> PathBuf {
        self.models().join("hf")
    }
    /// Marker files written once an engine's weights are fully downloaded.
    pub fn installed_markers(&self) -> PathBuf {
        self.models().join("installed")
    }
    pub fn user_presets(&self) -> PathBuf {
        self.home.join("presets")
    }

    pub fn engines_dir(&self) -> PathBuf {
        std::env::var_os("KINOKILN_ENGINES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.repo.join("engines"))
    }
    pub fn manifests_dir(&self) -> PathBuf {
        self.engines_dir().join("manifest")
    }
    pub fn worker_python(&self) -> PathBuf {
        self.engines_dir().join(".venv/bin/python")
    }
    /// The uv project an engine's worker runs in: the shared `engines/` project, or
    /// `engines/envs/<name>` for engines whose dependencies conflict with it.
    pub fn env_project(&self, env: Option<&str>) -> PathBuf {
        match env {
            Some(name) => self.engines_dir().join("envs").join(name),
            None => self.engines_dir(),
        }
    }
    pub fn env_python(&self, env: Option<&str>) -> PathBuf {
        self.env_project(env).join(".venv/bin/python")
    }
    /// Kinokiln's guides for agents (Claude Code skills).
    pub fn skills(&self) -> PathBuf {
        self.repo.join(".claude/skills")
    }
    pub fn repo_presets(&self) -> PathBuf {
        self.repo.join("presets")
    }

    /// Create every directory the daemon writes to.
    pub fn ensure(&self) -> std::io::Result<()> {
        for dir in [
            self.home.clone(),
            self.assets(),
            self.thumbs(),
            self.previews(),
            self.tmp(),
            self.run_dir(),
            self.logs(),
            self.hf_home(),
            self.installed_markers(),
            self.user_presets(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// True if `p` is inside the Kinokiln home (used to refuse serving arbitrary files).
    pub fn is_within_home(&self, p: &Path) -> bool {
        match (p.canonicalize(), self.home.canonicalize()) {
            (Ok(p), Ok(h)) => p.starts_with(h),
            _ => false,
        }
    }
}

fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The folder with the engines, presets and skills: the one the binary is in, whether that is
/// a source checkout (`target/release/kinokiln`) or an installation (`~/Kinokiln/app/bin/kinokiln`).
pub fn repo_root() -> PathBuf {
    if let Some(p) = std::env::var_os("KINOKILN_REPO") {
        return PathBuf::from(p);
    }
    std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .ok()
        .and_then(|exe| {
            exe.ancestors()
                .find(|dir| dir.join("engines/manifest").is_dir())
                .map(Path::to_path_buf)
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Where this process would get a Hugging Face token from. Workers run with `HF_HOME`
/// pointed into `~/Kinokiln`, which would hide a token saved by `hf auth login` (it lives in
/// the user's own HF home), so the daemon passes that file on as `HF_TOKEN_PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HfToken {
    /// `HF_TOKEN` (or the legacy `HUGGING_FACE_HUB_TOKEN`) is in the environment.
    Env,
    /// A token file from `hf auth login`.
    File(PathBuf),
    None,
}

impl HfToken {
    pub fn detect() -> HfToken {
        let set = |k: &str| std::env::var(k).is_ok_and(|v| !v.trim().is_empty());
        if set("HF_TOKEN") || set("HUGGING_FACE_HUB_TOKEN") {
            return HfToken::Env;
        }
        let file = match std::env::var_os("HF_TOKEN_PATH") {
            Some(p) => PathBuf::from(p),
            None => match std::env::var_os("HF_HOME") {
                Some(h) => PathBuf::from(h).join("token"),
                None => match std::env::var_os("HOME") {
                    Some(h) => PathBuf::from(h).join(".cache/huggingface/token"),
                    None => return HfToken::None,
                },
            },
        };
        let nonempty = std::fs::read_to_string(&file).is_ok_and(|t| !t.trim().is_empty());
        if nonempty {
            HfToken::File(file)
        } else {
            HfToken::None
        }
    }

    /// Short description for status output; never includes the token itself.
    pub fn describe(&self) -> String {
        match self {
            HfToken::Env => "HF_TOKEN environment variable".into(),
            HfToken::File(p) => format!("token file {}", p.display()),
            HfToken::None => "none (downloads are anonymous and rate-limited)".into(),
        }
    }
}
