//! Connecting Kinokiln to the AI apps on this Mac: each one's settings get an entry that starts
//! `kinokiln mcp`, and those that read skills get links to Kinokiln's guides.
//!
//! These settings belong to the user. Only Kinokiln's own entry is changed, a file that cannot be
//! read completely is left as it is, and disconnecting removes only what this installation added.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde_json::{Value, json};

use crate::video::tool;

const NAME: &str = "kinokiln";
/// Codex gives up on a tool after 60 s; a clip takes minutes.
const CODEX_TIMEOUT_S: i64 = 660;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    ClaudeCode,
    Codex,
    VsCode,
    Cursor,
    ClaudeDesktop,
    LmStudio,
}

pub const ALL: [Agent; 6] = [
    Agent::ClaudeCode,
    Agent::Codex,
    Agent::VsCode,
    Agent::Cursor,
    Agent::ClaudeDesktop,
    Agent::LmStudio,
];

impl Agent {
    /// What to type to choose it.
    pub fn id(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude-code",
            Agent::Codex => "codex",
            Agent::VsCode => "vscode",
            Agent::Cursor => "cursor",
            Agent::ClaudeDesktop => "claude-desktop",
            Agent::LmStudio => "lm-studio",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex",
            Agent::VsCode => "VS Code (Copilot)",
            Agent::Cursor => "Cursor",
            Agent::ClaudeDesktop => "Claude Desktop",
            Agent::LmStudio => "LM Studio",
        }
    }

    /// The settings file that lists its tool servers.
    fn settings(self, home: &Path) -> PathBuf {
        let support = home.join("Library/Application Support");
        match self {
            Agent::ClaudeCode => home.join(".claude.json"),
            Agent::Codex => home.join(".codex/config.toml"),
            Agent::VsCode => support.join("Code/User/mcp.json"),
            Agent::Cursor => home.join(".cursor/mcp.json"),
            Agent::ClaudeDesktop => support.join("Claude/claude_desktop_config.json"),
            Agent::LmStudio => lm_studio_home(home).join("mcp.json"),
        }
    }

    /// The object in that file with one entry per server.
    fn key(self) -> &'static str {
        match self {
            Agent::Codex => "mcp_servers",
            Agent::VsCode => "servers",
            _ => "mcpServers",
        }
    }

    /// Whether it is on this Mac: Claude Code by its command, which connects it, and the others by
    /// the settings folder they make when they first run.
    pub fn found(self, home: &Path) -> bool {
        match self {
            Agent::ClaudeCode => tool("claude").is_absolute(),
            _ => self
                .settings(home)
                .parent()
                .is_some_and(|folder| folder.is_dir()),
        }
    }

    /// The program its Kinokiln entry starts, if it has one.
    pub fn connected_to(self, home: &Path) -> Option<PathBuf> {
        let text = std::fs::read_to_string(self.settings(home)).ok()?;
        let command = if self == Agent::Codex {
            let doc: toml::Table = text.parse().ok()?;
            let entry = doc.get(self.key())?.get(NAME)?;
            entry.get("command")?.as_str()?.to_owned()
        } else {
            let doc: Value = serde_json::from_str(&text).ok()?;
            doc[self.key()][NAME]["command"].as_str()?.to_owned()
        };
        Some(PathBuf::from(command))
    }

    /// Where it looks for skills, if it reads them.
    fn skills(self, home: &Path) -> Option<PathBuf> {
        match self {
            Agent::ClaudeCode => Some(home.join(".claude/skills")),
            Agent::Codex | Agent::VsCode | Agent::Cursor => Some(home.join(".agents/skills")),
            Agent::ClaudeDesktop | Agent::LmStudio => None,
        }
    }

    /// Add Kinokiln, or point an earlier entry at this program. Returns skills with a name of ours
    /// that are the user's own, and were left alone.
    pub async fn connect(
        self,
        home: &Path,
        exe: &Path,
        skills: &Path,
    ) -> anyhow::Result<Vec<String>> {
        if self == Agent::ClaudeCode {
            // Replaces the entry of an earlier installation; there may be none.
            let _ = claude(&["mcp", "remove", "--scope", "user", NAME], None).await?;
            let add = ["mcp", "add", "--scope", "user", NAME, "--"];
            claude(&add, Some(exe)).await?.context("`claude mcp add`")?;
        } else {
            self.edit(home, Some(exe))?;
        }
        match self.skills(home) {
            Some(to) => link_skills(skills, &to),
            None => Ok(vec![]),
        }
    }

    /// Remove Kinokiln's entry if it starts this program. `false`: there was none.
    pub async fn disconnect(self, home: &Path, exe: &Path) -> anyhow::Result<bool> {
        let ours = self
            .connected_to(home)
            .is_some_and(|c| c.canonicalize().is_ok_and(|c| c == exe));
        if !ours {
            return Ok(false);
        }
        if self == Agent::ClaudeCode {
            let remove = ["mcp", "remove", "--scope", "user", NAME];
            claude(&remove, None)
                .await?
                .context("`claude mcp remove`")?;
        } else {
            self.edit(home, None)?;
        }
        Ok(true)
    }

    /// Set the entry's program, or remove the entry. The rest of the file stays.
    fn edit(self, home: &Path, exe: Option<&Path>) -> anyhow::Result<()> {
        let file = self.settings(home);
        let old = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let exe = exe
            .map(|e| e.to_str().context("the program's path is not UTF-8"))
            .transpose()?;
        let new = if self == Agent::Codex {
            edit_toml(&old, exe)
        } else {
            edit_json(&old, self.key(), exe)
        }
        .with_context(|| format!("{} was left as it is", file.display()))?;
        if new == old {
            return Ok(());
        }
        replace(&file, &new).with_context(|| format!("writing {}", file.display()))
    }
}

/// LM Studio notes where its folder is; older installations use another place.
fn lm_studio_home(home: &Path) -> PathBuf {
    std::fs::read_to_string(home.join(".lmstudio-home-pointer"))
        .map(|p| PathBuf::from(p.trim()))
        .ok()
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".lmstudio"))
}

/// Run the `claude` command. The outer error: it could not start; the inner: it failed.
async fn claude(args: &[&str], exe: Option<&Path>) -> anyhow::Result<anyhow::Result<()>> {
    let mut args: Vec<OsString> = args.iter().map(Into::into).collect();
    if let Some(exe) = exe {
        args.extend([exe.into(), "mcp".into()]);
    }
    let out = tokio::process::Command::new(tool("claude"))
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .context("starting `claude`")?;
    if out.status.success() {
        return Ok(Ok(()));
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Ok(Err(anyhow::anyhow!("{said}")))
}

fn edit_json(old: &str, key: &str, exe: Option<&str>) -> anyhow::Result<String> {
    let mut doc: Value = if old.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(old).context("it is not plain JSON (it may have comments)")?
    };
    let root = doc.as_object_mut().context("it is not a JSON object")?;
    let Some(exe) = exe else {
        if let Some(servers) = root.get_mut(key).and_then(Value::as_object_mut) {
            servers.shift_remove(NAME);
        }
        return Ok(serde_json::to_string_pretty(&doc)? + "\n");
    };
    let servers = root.entry(key).or_insert_with(|| json!({}));
    let servers = servers
        .as_object_mut()
        .with_context(|| format!("its {key:?} is not an object"))?;
    let entry = servers.entry(NAME).or_insert_with(|| json!({}));
    let entry = entry
        .as_object_mut()
        .with_context(|| format!("its {NAME:?} entry is not an object"))?;
    if entry.get("command") == Some(&json!(exe)) && entry.get("args") == Some(&json!(["mcp"])) {
        return Ok(old.to_owned());
    }
    entry.insert("command".into(), json!(exe));
    entry.insert("args".into(), json!(["mcp"]));
    Ok(serde_json::to_string_pretty(&doc)? + "\n")
}

fn edit_toml(old: &str, exe: Option<&str>) -> anyhow::Result<String> {
    use toml_edit::{Array, DocumentMut, Item, Table, value};
    let mut doc: DocumentMut = old.parse().context("it is not valid TOML")?;
    let key = Agent::Codex.key();
    let Some(exe) = exe else {
        if let Some(servers) = doc.get_mut(key).and_then(Item::as_table_like_mut) {
            servers.remove(NAME);
        }
        return Ok(doc.to_string());
    };
    let servers = doc.entry(key).or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let servers = servers
        .as_table_like_mut()
        .with_context(|| format!("its {key:?} is not a table"))?;
    let entry = servers
        .entry(NAME)
        .or_insert_with(|| Item::Table(Table::new()));
    let entry = entry
        .as_table_like_mut()
        .with_context(|| format!("its {NAME:?} entry is not a table"))?;
    if entry.get("command").and_then(Item::as_str) != Some(exe) {
        entry.insert("command", value(exe));
    }
    let args = entry.get("args").and_then(Item::as_array);
    if !args.is_some_and(|a| a.len() == 1 && a.get(0).and_then(|v| v.as_str()) == Some("mcp")) {
        entry.insert("args", value(Array::from_iter(["mcp"])));
    }
    if !entry.contains_key("tool_timeout_sec") {
        entry.insert("tool_timeout_sec", value(CODEX_TIMEOUT_S));
    }
    Ok(doc.to_string())
}

/// Replace a file in one step, keeping its permissions, and following a link to the real file.
fn replace(file: &Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let real = file.canonicalize().unwrap_or_else(|_| file.to_owned());
    let mut part = real.clone().into_os_string();
    part.push(format!(".kinokiln-{}", std::process::id()));
    let part = PathBuf::from(part);
    let write = || -> std::io::Result<()> {
        // These files can hold keys: nobody else may read the copy either.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        if let Ok(m) = std::fs::metadata(&real) {
            std::fs::set_permissions(&part, m.permissions())?;
        }
        std::fs::rename(&part, &real)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })?;
    Ok(())
}

/// The agents in an answer: `all` of `offered`, `none`, or ids separated by commas or spaces.
pub fn parse(answer: &str, offered: &[Agent]) -> anyhow::Result<Vec<Agent>> {
    match answer.trim().to_lowercase().as_str() {
        "" | "none" | "n" | "no" => return Ok(vec![]),
        "all" | "y" | "yes" => return Ok(offered.to_vec()),
        _ => {}
    }
    let mut out = vec![];
    for id in answer
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        let Some(agent) = ALL.into_iter().find(|a| a.id().eq_ignore_ascii_case(id)) else {
            let ids: Vec<_> = ALL.iter().map(|a| a.id()).collect();
            bail!(
                "there is no app called {id:?}; choose from {}",
                ids.join(", ")
            );
        };
        if !out.contains(&agent) {
            out.push(agent);
        }
    }
    Ok(out)
}

/// Link every skill in `from` into `to`. Links are Kinokiln's to replace; anything else with the
/// same name is the user's, and is returned instead.
fn link_skills(from: &Path, to: &Path) -> anyhow::Result<Vec<String>> {
    std::fs::create_dir_all(to)?;
    let mut kept = vec![];
    let skills = std::fs::read_dir(from).with_context(|| format!("reading {}", from.display()))?;
    for skill in skills.filter_map(Result::ok) {
        if !skill.path().join("SKILL.md").is_file() {
            continue;
        }
        let link = to.join(skill.file_name());
        match std::fs::symlink_metadata(&link) {
            Ok(m) if m.is_symlink() => std::fs::remove_file(&link)?,
            Ok(_) => {
                kept.push(link.display().to_string());
                continue;
            }
            Err(_) => {}
        }
        std::os::unix::fs::symlink(skill.path(), &link)?;
    }
    kept.sort();
    Ok(kept)
}

/// Remove the links to this installation's skills, wherever agents look for them.
pub fn unlink_skills(home: &Path, skills: &Path) -> anyhow::Result<()> {
    let skills = skills.canonicalize()?;
    // Links may go through the other folder, so find them all before removing any.
    let mut ours = vec![];
    for folder in [".agents/skills", ".claude/skills"] {
        let Ok(entries) = std::fs::read_dir(home.join(folder)) else {
            continue;
        };
        for link in entries.filter_map(Result::ok).map(|e| e.path()) {
            let inside = || link.canonicalize().is_ok_and(|p| p.starts_with(&skills));
            if link.is_symlink() && inside() {
                ours.push(link);
            }
        }
    }
    for link in ours {
        std::fs::remove_file(link)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPS: [Agent; 5] = [
        Agent::Codex,
        Agent::VsCode,
        Agent::Cursor,
        Agent::ClaudeDesktop,
        Agent::LmStudio,
    ];

    /// A home folder, a program and one skill.
    fn mac() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("app/kinokiln");
        let skills = dir.path().join("app/skills");
        std::fs::create_dir_all(skills.join("kinokiln-a")).unwrap();
        std::fs::write(skills.join("kinokiln-a/SKILL.md"), "x").unwrap();
        std::fs::write(&exe, "").unwrap();
        (dir, exe.clone(), skills)
    }

    #[tokio::test]
    async fn every_app_connects_and_disconnects() {
        let (dir, exe, skills) = mac();
        let home = dir.path();
        let real = exe.canonicalize().unwrap();
        for app in APPS {
            assert!(!app.found(home), "{app:?}");
            std::fs::create_dir_all(app.settings(home).parent().unwrap()).unwrap();
            assert!(app.found(home), "{app:?}");
            assert_eq!(app.connected_to(home), None);
            app.connect(home, &exe, &skills).await.unwrap();
            assert_eq!(app.connected_to(home), Some(exe.clone()), "{app:?}");
            let once = std::fs::read(app.settings(home)).unwrap();
            app.connect(home, &exe, &skills).await.unwrap();
            assert_eq!(std::fs::read(app.settings(home)).unwrap(), once, "{app:?}");
        }
        assert!(home.join(".agents/skills/kinokiln-a/SKILL.md").is_file());
        for app in APPS {
            let other = Path::new("/other/kinokiln");
            assert!(
                !app.disconnect(home, other).await.unwrap(),
                "not that one's"
            );
            assert!(app.disconnect(home, &real).await.unwrap(), "{app:?}");
            assert_eq!(app.connected_to(home), None, "{app:?}");
        }
        std::fs::create_dir_all(home.join(".agents/skills/mine")).unwrap();
        unlink_skills(home, &skills).unwrap();
        assert!(!home.join(".agents/skills/kinokiln-a").is_symlink());
        assert!(home.join(".agents/skills/mine").is_dir());
    }

    #[test]
    fn the_rest_of_a_json_file_stays() {
        let old = r#"{"z": 1, "mcpServers": {"b": {"url": "u"}, "kinokiln": {"command": "/old", "env": {"K": "v"}}}, "a": [2]}"#;
        let new = edit_json(old, "mcpServers", Some("/new")).unwrap();
        let doc: Value = serde_json::from_str(&new).unwrap();
        let want = json!({"z": 1, "mcpServers": {"b": {"url": "u"},
            "kinokiln": {"command": "/new", "args": ["mcp"], "env": {"K": "v"}}}, "a": [2]});
        assert_eq!(doc, want);
        assert!(new.find("\"z\"") < new.find("\"a\""), "in the same order");
        let gone: Value =
            serde_json::from_str(&edit_json(&new, "mcpServers", None).unwrap()).unwrap();
        let want = json!({"z": 1, "mcpServers": {"b": {"url": "u"}}, "a": [2]});
        assert_eq!(gone, want);
    }

    #[test]
    fn the_rest_of_a_toml_file_stays() {
        let old =
            "# mine\nmodel = \"x\"  # best\n\n[mcp_servers.b]\ncommand = \"b\"\n\n[tui]\nq = 1\n";
        let new = edit_toml(old, Some("/new")).unwrap();
        for line in old.lines() {
            assert!(new.contains(line), "{line:?} in\n{new}");
        }
        let doc: toml::Table = new.parse().unwrap();
        let entry = &doc["mcp_servers"]["kinokiln"];
        assert_eq!(entry["command"].as_str(), Some("/new"));
        assert_eq!(entry["tool_timeout_sec"].as_integer(), Some(660));
        assert_eq!(edit_toml(&new, None).unwrap(), old);

        let chosen =
            "[mcp_servers.kinokiln]\ncommand = \"/old\"\nargs = [\"mcp\"]\ntool_timeout_sec = 90\n";
        let new = edit_toml(chosen, Some("/new")).unwrap();
        assert_eq!(new, chosen.replace("/old", "/new"), "their time limit");
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_read_is_not_touched() {
        let (dir, exe, skills) = mac();
        for (app, text) in [
            (Agent::VsCode, "{\n  // my servers\n  \"servers\": {}\n}"),
            (Agent::Cursor, "{\"mcpServers\": []}"),
            (Agent::Codex, "model = \n"),
        ] {
            let file = app.settings(dir.path());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, text).unwrap();
            assert!(app.connect(dir.path(), &exe, &skills).await.is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[tokio::test]
    async fn links_and_permissions_of_a_settings_file_stay() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, exe, skills) = mac();
        let file = Agent::Cursor.settings(dir.path());
        let real = dir.path().join("dotfiles.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, PermissionsExt::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&real, &file).unwrap();
        Agent::Cursor
            .connect(dir.path(), &exe, &skills)
            .await
            .unwrap();
        assert!(file.is_symlink());
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        assert!(std::fs::read_to_string(&real).unwrap().contains("kinokiln"));
    }

    #[test]
    fn answers_become_agents() {
        let offered = [Agent::Codex, Agent::Cursor];
        assert_eq!(parse("yes\n", &offered).unwrap(), offered);
        assert!(parse("\n", &offered).unwrap().is_empty());
        assert_eq!(
            parse("Cursor, vscode cursor", &offered).unwrap(),
            [Agent::Cursor, Agent::VsCode]
        );
        assert!(parse("emacs", &offered).is_err());
    }

    #[test]
    fn skills_are_linked_without_touching_the_users_own() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("app"), dir.path().join("agent"));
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

        let kept = link_skills(&from, &to).unwrap();
        assert_eq!(kept, [to.join("kinokiln-b").display().to_string()]);
        assert_eq!(
            std::fs::read_link(to.join("kinokiln-a")).unwrap(),
            from.join("kinokiln-a")
        );
        assert!(to.join("kinokiln-b/mine").exists());
        assert!(!to.join("not-a-skill").exists());
    }
}
