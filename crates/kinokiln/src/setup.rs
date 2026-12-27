//! `kinokiln setup`: the Python environment, the models this Mac can run, and the connection
//! to Claude Code. Every step can be run again.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::config::Config;
use crate::engines::{EngineSpec, Registry};
use crate::paths::Paths;
use crate::video::tool;

/// What a first film needs, in the order it is used.
const STARTER_TASKS: [&str; 6] = ["t2i", "edit", "t2v", "tts", "music", "transcribe"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Runs beside other apps.
    Good,
    /// Runs with most other apps closed.
    Tight,
    No,
}

pub fn fit(spec: &EngineSpec, total_gb: f64, cfg: &Config) -> Fit {
    if spec.peak_memory_gb <= cfg.memory_budget_gb {
        Fit::Good
    } else if spec.peak_memory_gb <= total_gb - cfg.memory_reserve_gb {
        Fit::Tight
    } else {
        Fit::No
    }
}

/// The models to offer first: for each step of a film, the engine Kinokiln would pick, among
/// those this Mac can run and anyone may download.
pub fn suggest<'a>(reg: &'a Registry, total_gb: f64, cfg: &Config) -> Vec<&'a EngineSpec> {
    let mut out: Vec<&EngineSpec> = Vec::new();
    for task in STARTER_TASKS {
        let best = reg
            .all()
            .iter()
            .filter(|s| {
                !s.hidden
                    && s.supports(task)
                    && reg.is_allowed(s, cfg)
                    && !s.weights.iter().any(|w| w.gated)
                    && fit(s, total_gb, cfg) != Fit::No
            })
            .max_by_key(|s| s.priority);
        if let Some(s) = best.filter(|s| !out.iter().any(|o| o.id == s.id)) {
            out.push(s);
        }
    }
    out
}

/// Turn an answer or `--models` value into engine ids: `all` (everything suggested), `none`,
/// or ids separated by commas or spaces.
pub fn parse_choice(
    answer: &str,
    suggested: &[&EngineSpec],
    reg: &Registry,
) -> anyhow::Result<Vec<String>> {
    match answer.trim().to_lowercase().as_str() {
        "" | "none" | "n" | "no" => return Ok(vec![]),
        "all" | "y" | "yes" => return Ok(suggested.iter().map(|s| s.id.clone()).collect()),
        _ => {}
    }
    let mut ids: Vec<String> = Vec::new();
    for id in answer
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        let known = reg.get(id).filter(|s| !s.hidden);
        let spec = known.with_context(|| format!("there is no model called {id:?}"))?;
        if !ids.contains(&spec.id) {
            ids.push(spec.id.clone());
        }
    }
    Ok(ids)
}

/// The models to download now. Asks when there is someone to ask; otherwise downloads nothing
/// that was not named.
pub fn choose_models(
    paths: &Paths,
    cfg: &Config,
    asked: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let reg = Registry::load(&paths.manifests_dir())?;
    let total_gb = crate::sysmem::Probe::system(&crate::sysmem::Os)
        .context("reading this Mac's memory")?
        .total_gb;
    let suggested = suggest(&reg, total_gb, cfg);
    let wanted = |ids: Vec<String>| -> Vec<String> {
        let missing = |id: &String| reg.get(id).is_some_and(|s| !reg.is_installed(s, paths));
        ids.into_iter().filter(missing).collect()
    };
    if let Some(answer) = asked {
        return Ok(wanted(parse_choice(answer, &suggested, &reg)?));
    }

    println!(
        "\nModels for this Mac ({:.0} GB of memory). Each is downloaded once:\n",
        total_gb * 1e9 / (1u64 << 30) as f64
    );
    for s in reg.all().iter().filter(|s| !s.hidden) {
        let note = if reg.is_installed(s, paths) {
            "installed"
        } else {
            match fit(s, total_gb, cfg) {
                Fit::No => "needs more memory than this Mac has",
                _ if s.weights.iter().any(|w| w.gated) => "accept its terms on Hugging Face first",
                Fit::Tight if suggested.iter().any(|o| o.id == s.id) => {
                    "suggested; close other apps while it runs"
                }
                Fit::Good if suggested.iter().any(|o| o.id == s.id) => "suggested",
                Fit::Tight => "close other apps while it runs",
                Fit::Good => "",
            }
        };
        println!(
            "  {:<16} {:<34} {:>5.1} GB  {note}",
            s.id,
            s.name,
            s.download_gb()
        );
    }
    let missing = wanted(suggested.iter().map(|s| s.id.clone()).collect());
    if missing.is_empty() {
        println!("\nEverything suggested is installed.");
        return Ok(vec![]);
    }
    let size: f64 = missing
        .iter()
        .filter_map(|id| reg.get(id))
        .map(|s| s.download_gb())
        .sum();
    if !std::io::stdin().is_terminal() {
        println!(
            "\nInstall them with `kinokiln setup --models all`, or one with `kinokiln pull <id>`."
        );
        return Ok(vec![]);
    }
    loop {
        print!(
            "\nDownload the suggested ones now ({size:.0} GB)? [yes / no / names from the list] "
        );
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            return Ok(vec![]);
        }
        match parse_choice(&line, &suggested, &reg) {
            Ok(ids) => return Ok(wanted(ids)),
            Err(e) => println!("{e}"),
        }
    }
}

/// Refuse a download that would fill the disk. Keeps 10 GB free.
pub fn check_space(paths: &Paths, ids: &[String]) -> anyhow::Result<()> {
    let reg = Registry::load(&paths.manifests_dir())?;
    let need: f64 = ids
        .iter()
        .filter_map(|id| reg.get(id))
        .map(|s| s.download_gb())
        .sum();
    if let Some(free) = free_gb(&paths.home)
        && need + 10.0 > free
    {
        bail!("these models take {need:.0} GB and the disk has {free:.0} GB free");
    }
    Ok(())
}

fn free_gb(dir: &Path) -> Option<f64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `st` is a valid out pointer.
    (unsafe { libc::statvfs(path.as_ptr(), &mut st) } == 0)
        .then(|| st.f_bavail as f64 * st.f_frsize as f64 / 1e9)
}

/// Make Kinokiln available everywhere on this Mac: the `kinokiln` command, and in every Claude
/// Code session the MCP server and the skills (as links into this installation).
pub async fn connect_claude(paths: &Paths) -> anyhow::Result<()> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let home = PathBuf::from(home);
    let exe = std::env::current_exe()?.canonicalize()?;
    let command = home.join(".local/bin/kinokiln");
    if !link_command(&exe, &command)? {
        println!(
            "note {} is another program; run Kinokiln as {}",
            command.display(),
            exe.display()
        );
    } else if on_path(&home.join(".local/bin")) {
        println!("Command ready: kinokiln");
    } else {
        println!(
            "Command linked: {}\nnote ~/.local/bin is not on your PATH. Run this, then open a new Terminal window:\n  echo 'export PATH=\"$HOME/.local/bin:$PATH\"' >> ~/.zprofile",
            command.display()
        );
    }
    let (linked, kept) = link_skills(
        &paths.repo.join(".claude/skills"),
        &home.join(".claude/skills"),
    )?;
    println!("Claude Code skills linked: {linked}");
    for name in kept {
        println!("note ~/.claude/skills/{name} is not Kinokiln's; left as it is");
    }
    let claude = |args: Vec<std::ffi::OsString>| {
        let mut c = tokio::process::Command::new(tool("claude"));
        c.args(args).stdin(std::process::Stdio::null());
        c
    };
    let words = |s: &str| s.split(' ').map(Into::into).collect::<Vec<_>>();
    // Replaces the entry of an earlier installation; there may be none.
    let removed = claude(words("mcp remove --scope user kinokiln"))
        .output()
        .await;
    if removed.is_err() {
        println!(
            "note Claude Code was not found. Once it is installed, run `kinokiln setup --claude`"
        );
        return Ok(());
    }
    let mut add = words("mcp add --scope user kinokiln --");
    add.extend([exe.into_os_string(), "mcp".into()]);
    let out = claude(add).output().await?;
    if !out.status.success() {
        bail!(
            "`claude mcp add` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    println!("Claude Code connected: the kinokiln tools load in new sessions");
    Ok(())
}

/// Link the `kinokiln` command to this program. An older link is replaced; a file that is not a
/// link is someone else's, stays, and gives `false`.
fn link_command(exe: &Path, link: &Path) -> anyhow::Result<bool> {
    match std::fs::symlink_metadata(link) {
        Ok(m) if m.is_symlink() => std::fs::remove_file(link)?,
        Ok(_) => return Ok(false),
        Err(_) => {}
    }
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::os::unix::fs::symlink(exe, link).with_context(|| format!("linking {}", link.display()))?;
    Ok(true)
}

fn on_path(dir: &Path) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir))
}

/// Link every skill in `from` into `to`. Links are Kinokiln's to replace; anything else with the
/// same name is the user's, and is returned instead.
fn link_skills(from: &Path, to: &Path) -> anyhow::Result<(usize, Vec<String>)> {
    std::fs::create_dir_all(to)?;
    let (mut linked, mut kept) = (0, vec![]);
    let skills = std::fs::read_dir(from).with_context(|| format!("reading {}", from.display()))?;
    for skill in skills.filter_map(Result::ok) {
        if !skill.path().join("SKILL.md").is_file() {
            continue;
        }
        let link = to.join(skill.file_name());
        match std::fs::symlink_metadata(&link) {
            Ok(m) if m.is_symlink() => std::fs::remove_file(&link)?,
            Ok(_) => {
                kept.push(skill.file_name().to_string_lossy().into_owned());
                continue;
            }
            Err(_) => {}
        }
        std::os::unix::fs::symlink(skill.path(), &link)?;
        linked += 1;
    }
    kept.sort();
    Ok((linked, kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: Vec<&EngineSpec>) -> Vec<&str> {
        v.iter().map(|s| s.id.as_str()).collect()
    }

    /// What `Config::default` gives on a Mac with this many GiB.
    fn mac(gib: f64) -> (f64, Config) {
        let total = gib * (1u64 << 30) as f64 / 1e9;
        let cfg = Config {
            memory_budget_gb: total * 0.7,
            memory_reserve_gb: 3.0,
            ..Config::default()
        };
        (total, cfg)
    }

    #[test]
    fn suggestions_follow_the_memory() {
        let reg = Registry::load(&crate::paths::repo_root().join("engines/manifest")).unwrap();
        let film = [
            "z-image-turbo",
            "flux2-klein-4b",
            "ltx-2-3",
            "qwen3-tts",
            "ace-step-1-5",
            "whisper-turbo",
        ];
        let (total, cfg) = mac(36.0);
        assert_eq!(ids(suggest(&reg, total, &cfg)), film);
        let (total, cfg) = mac(16.0);
        assert_eq!(ids(suggest(&reg, total, &cfg)), film);
        assert_eq!(
            fit(reg.get("z-image-turbo").unwrap(), total, &cfg),
            Fit::Tight
        );
        assert_eq!(fit(reg.get("seedvr2-3b").unwrap(), total, &cfg), Fit::No);
        let (total, cfg) = mac(8.0);
        assert_eq!(
            ids(suggest(&reg, total, &cfg)),
            ["qwen3-tts", "whisper-turbo"]
        );
    }

    #[test]
    fn answers_become_engine_ids() {
        let reg = Registry::load(&crate::paths::repo_root().join("engines/manifest")).unwrap();
        let (total, cfg) = mac(36.0);
        let s = suggest(&reg, total, &cfg);
        assert_eq!(parse_choice("yes\n", &s, &reg).unwrap().len(), 6);
        assert!(
            parse_choice("\n", &s, &reg).unwrap().is_empty(),
            "no answer downloads nothing"
        );
        assert_eq!(
            parse_choice("ltx-2-5, whisper-turbo ltx-2-5\n", &s, &reg).unwrap(),
            ["ltx-2-5", "whisper-turbo"]
        );
        assert!(parse_choice("sora", &s, &reg).is_err());
        assert!(
            parse_choice("fake", &s, &reg).is_err(),
            "test engines are not offered"
        );
    }

    #[test]
    fn the_command_is_linked_unless_the_name_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(".local/bin/kinokiln");
        assert!(link_command(Path::new("/old/kinokiln"), &link).unwrap());
        assert!(link_command(Path::new("/new/kinokiln"), &link).unwrap());
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("/new/kinokiln")
        );
        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, "mine").unwrap();
        assert!(!link_command(Path::new("/new/kinokiln"), &link).unwrap());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");
    }

    #[test]
    fn skills_are_linked_without_touching_the_users_own() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("app"), dir.path().join("claude"));
        for name in ["kinokiln-a", "kinokiln-b", "not-a-skill"] {
            std::fs::create_dir_all(from.join(name)).unwrap();
        }
        for name in ["kinokiln-a", "kinokiln-b"] {
            std::fs::write(from.join(name).join("SKILL.md"), "x").unwrap();
        }
        std::fs::create_dir_all(to.join("kinokiln-b")).unwrap();
        std::fs::write(to.join("kinokiln-b/mine"), "keep").unwrap();
        // A link left by an installation that is gone.
        std::os::unix::fs::symlink("/gone/kinokiln-a", to.join("kinokiln-a")).unwrap();

        let (linked, kept) = link_skills(&from, &to).unwrap();
        assert_eq!((linked, kept), (1, vec!["kinokiln-b".to_string()]));
        assert_eq!(
            std::fs::read_link(to.join("kinokiln-a")).unwrap(),
            from.join("kinokiln-a")
        );
        assert!(to.join("kinokiln-b/mine").exists());
        assert!(!to.join("not-a-skill").exists());
    }
}
