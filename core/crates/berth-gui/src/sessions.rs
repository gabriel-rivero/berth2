//! Past agent sessions as they sit on disk, newest first, for the Sessions menu.
//!
//! Each CLI keeps its own history: Claude Code and Command Code write JSONL
//! transcripts, Copilot and opencode answer queries through the `sqlite3` CLI.
//! Nothing here is Berth state; a row is resumable because that CLI can resume
//! it. Reading is bounded, so a large history does not stall the menu.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// How many rows the menu shows.
pub const DEFAULT_LIMIT: usize = 15;

/// Enough for `cwd` (first records) and `aiTitle` (seen around 300 KB in).
const HEAD_BYTES: u64 = 1 << 20;
const TAIL_BYTES: u64 = 1 << 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Harness {
    Claude,
    Copilot,
    Opencode,
    CommandCode,
}

impl Harness {
    /// The provider id `Theme::provider_glyph` knows, so the menu and sidebar
    /// draw the same glyph for a harness.
    pub fn provider(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Copilot => "copilot",
            Self::Opencode => "opencode",
            Self::CommandCode => "command-code",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Copilot => "copilot",
            Self::Opencode => "opencode",
            Self::CommandCode => "cmd",
        }
    }

    /// The command that resumes `id`. The menu types it into a normal shell, so
    /// PATH and the user's aliases apply, the same as the `sessions` function.
    pub fn resume_command(self, id: &str) -> String {
        match self {
            Self::Claude => format!("claude --resume {id}"),
            Self::Copilot => format!("copilot --resume {id}"),
            Self::Opencode => format!("opencode --session {id}"),
            Self::CommandCode => format!("cmd --resume {id}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastSession {
    pub harness: Harness,
    pub id: String,
    pub directory: String,
    pub title: String,
    /// Epoch seconds, the same unit both CLI stores keep.
    pub updated: u64,
}

impl PastSession {
    /// A resume id is typed into a shell, so an id outside the characters the
    /// CLIs use is refused instead of quoted, the same rule as `sessions.sh`.
    pub fn has_safe_id(&self) -> bool {
        !self.id.is_empty()
            && self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    }

    pub fn resume_command(&self) -> String {
        self.harness.resume_command(&self.id)
    }

    /// The tab keeps the harness name first so a row of tabs stays readable.
    pub fn tab_label(&self) -> String {
        if self.title.is_empty() {
            self.harness.display().to_string()
        } else {
            let mut name = format!("{} {}", self.harness.display(), self.title);
            truncate(&mut name, 40);
            name
        }
    }

    /// The row as the menu shows it right now.
    pub fn menu_label(&self) -> String {
        self.menu_label_at(now_epoch(), home_dir().as_deref())
    }

    /// One menu row: age, harness, directory, title, because the menu has no
    /// columns and the title alone does not say where the session ran.
    pub fn menu_label_at(&self, now: u64, home: Option<&Path>) -> String {
        let title = if self.title.is_empty() {
            "(untitled)".to_string()
        } else {
            self.title.clone()
        };
        let mut title = title;
        truncate(&mut title, 60);
        format!(
            "{}  {} {}  {}  {}",
            age(now.saturating_sub(self.updated)),
            crate::theme::Theme::provider_glyph(self.harness.provider()),
            self.harness.display(),
            short_directory(&self.directory, home),
            title
        )
    }
}

/// Where each CLI keeps its history. Overridable so tests can point at
/// fixtures; the environment overrides are the ones the CLIs themselves honour.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    pub claude_projects: Option<PathBuf>,
    pub copilot_database: Option<PathBuf>,
    pub opencode_database: Option<PathBuf>,
    pub command_code_projects: Option<PathBuf>,
}

impl Sources {
    pub fn from_env() -> Self {
        Self::from_map(&std::env::vars().collect())
    }

    fn from_map(vars: &BTreeMap<String, String>) -> Self {
        let home = home_dir();
        let setting = |key: &str| {
            vars.get(key)
                .filter(|value| !value.is_empty())
                .map(|value| expand_home(value, home.as_deref()))
        };
        let data_home = setting("XDG_DATA_HOME")
            .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
        let claude_home =
            setting("CLAUDE_CONFIG_DIR").or_else(|| home.as_ref().map(|home| home.join(".claude")));
        let command_code_home = setting("COMMANDCODE_HOME")
            .or_else(|| home.as_ref().map(|home| home.join(".commandcode")));
        Self {
            claude_projects: claude_home.map(|home| home.join("projects")),
            copilot_database: setting("COPILOT_DB").or_else(|| {
                home.as_ref()
                    .map(|home| home.join(".copilot/session-store.db"))
            }),
            opencode_database: data_home.map(|home| home.join("opencode/opencode.db")),
            command_code_projects: command_code_home.map(|home| home.join("projects")),
        }
    }
}

/// The newest `limit` sessions whose directory still exists, newest first.
pub fn recent(limit: usize) -> Vec<PastSession> {
    recent_from(&Sources::from_env(), limit)
}

fn recent_from(sources: &Sources, limit: usize) -> Vec<PastSession> {
    let mut rows = Vec::new();
    if let Some(root) = &sources.claude_projects {
        rows.extend(jsonl_sessions(root, Harness::Claude, limit));
    }
    if let Some(root) = &sources.command_code_projects {
        rows.extend(jsonl_sessions(root, Harness::CommandCode, limit));
    }
    if let Some(database) = &sources.copilot_database {
        rows.extend(copilot_sessions(database, limit));
    }
    if let Some(database) = &sources.opencode_database {
        rows.extend(opencode_sessions(database, limit));
    }
    rows.retain(|session| session.has_safe_id() && Path::new(&session.directory).is_dir());
    rows.sort_by_key(|row| std::cmp::Reverse(row.updated));
    rows.truncate(limit);
    rows
}

// ---- JSONL stores ------------------------------------------------------

/// `projects/<project>/<id>.jsonl`, with nested subagent transcripts ignored
/// because they are not sessions.
fn jsonl_sessions(root: &Path, harness: Harness, limit: usize) -> Vec<PastSession> {
    let mut files = Vec::new();
    let Ok(projects) = fs::read_dir(root) else {
        return Vec::new();
    };
    for project in projects.flatten() {
        let Ok(entries) = fs::read_dir(project.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension() != Some(OsStr::new("jsonl"))
                || path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().ends_with(".checkpoints.jsonl"))
            {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|span| span.as_secs())
                .unwrap_or(0);
            files.push((modified, path));
        }
    }
    files.sort_by_key(|(updated, _)| std::cmp::Reverse(*updated));
    files
        .into_iter()
        .take(limit)
        .filter_map(|(updated, path)| {
            let id = path.file_stem()?.to_string_lossy().into_owned();
            let (directory, title) = match harness {
                Harness::CommandCode => command_code_metadata(&path)?,
                _ => claude_metadata(&path)?,
            };
            Some(PastSession {
                harness,
                id,
                directory,
                title,
                updated,
            })
        })
        .collect()
}

/// `cwd` is in the first records and `aiTitle` can be far in, so the head
/// covers both in the common case and the tail catches late titles.
fn claude_metadata(path: &Path) -> Option<(String, String)> {
    let head = read_at(path, 0, HEAD_BYTES)?;
    let directory = first_json_string(&head, "cwd")?;
    if directory.is_empty() {
        return None;
    }
    let mut title = first_json_string(&head, "aiTitle").unwrap_or_default();
    if title.is_empty() {
        let size = fs::metadata(path).ok()?.len();
        if size > HEAD_BYTES
            && let Some(tail) = read_at(path, size - TAIL_BYTES, TAIL_BYTES)
        {
            title = first_json_string(&tail, "aiTitle").unwrap_or_default();
        }
    }
    Some((directory, title))
}

fn command_code_metadata(path: &Path) -> Option<(String, String)> {
    let head = read_at(path, 0, 64 << 10)?;
    let directory = first_json_string(&head, "cwd")?;
    if directory.is_empty() {
        return None;
    }
    let mut title = String::new();
    let meta = path.with_extension("meta.json");
    if let Ok(bytes) = fs::read(&meta)
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(text) = value.get("title").and_then(|value| value.as_str())
    {
        title = text.to_string();
    }
    Some((directory, title))
}

fn read_at(path: &Path, offset: u64, length: u64) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset)).ok()?;
    }
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The first string value of `key` in compact JSON. The quoted slice goes back
/// through the JSON parser so escapes are undone rather than copied out raw.
pub fn first_json_string(bytes: &[u8], key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = find(bytes, needle.as_bytes())? + needle.len();
    let mut quoted = Vec::with_capacity(64);
    quoted.push(b'"');
    let mut escaped = false;
    for &byte in &bytes[start..] {
        quoted.push(byte);
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            break;
        }
    }
    if quoted.len() < 3 || quoted.last() != Some(&b'"') {
        return None;
    }
    serde_json::from_slice::<String>(&quoted).ok()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// ---- SQLite stores -----------------------------------------------------

fn copilot_sessions(database: &Path, limit: usize) -> Vec<PastSession> {
    let sql = format!(
        "select cast(strftime('%s', updated_at) as integer), coalesce(cwd, ''), {}, \
         id from sessions order by updated_at desc limit {limit}",
        clean("coalesce(summary, '')")
    );
    parse_columns(&sqlite_rows(database, &sql), Harness::Copilot)
}

fn opencode_sessions(database: &Path, limit: usize) -> Vec<PastSession> {
    let has_v2 = sqlite_rows(
        database,
        "select count(*) from sqlite_master where name = 'session_v2'",
    )
    .first()
    .and_then(|row| row.first())
    .is_some_and(|count| count == "1");
    let table = if has_v2 { "session_v2" } else { "session" };
    let sql = format!(
        "select time_updated / 1000, directory, {}, id \
         from {table} where parent_id is null and time_archived is null \
         order by time_updated desc limit {limit}",
        clean("coalesce(title, '')")
    );
    parse_columns(&sqlite_rows(database, &sql), Harness::Opencode)
}

/// A menu item is one line, so a newline or tab inside a stored title would
/// break the row. Trim it in SQL rather than at every display site.
fn clean(column: &str) -> String {
    format!(
        "substr(replace(replace(replace({column}, char(10), ' '), char(13), ' '), \
         char(9), ' '), 1, 140)"
    )
}

/// `epoch, directory, title, id` per row.
fn parse_columns(rows: &[Vec<String>], harness: Harness) -> Vec<PastSession> {
    rows.iter()
        .filter(|row| row.len() == 4)
        .filter_map(|row| {
            let updated = row[0].parse::<u64>().ok()?;
            Some(PastSession {
                harness,
                id: row[3].clone(),
                directory: row[1].clone(),
                title: row[2].clone(),
                updated,
            })
        })
        .collect()
}

/// Rows from a read-only SQLite query through the `sqlite3` CLI, the same tool
/// `sessions.sh` uses. A missing binary returns no rows, which costs the two
/// database-backed harnesses on that machine and nothing else.
fn sqlite_rows(database: &Path, sql: &str) -> Vec<Vec<String>> {
    let direct = run_sqlite(database.to_str().map(str::to_string), sql);
    if !direct.is_empty() {
        return direct;
    }
    // A writer can hold the file in a mode that refuses a shared reader (the
    // Copilot store does); immutable reads the last committed pages.
    let immutable = format!("file:{}?immutable=1", database.display());
    run_sqlite(Some(immutable), sql)
}

fn run_sqlite(database: Option<String>, sql: &str) -> Vec<Vec<String>> {
    let Some(database) = database else {
        return Vec::new();
    };
    let output = Command::new("sqlite3")
        .args(["-readonly", "-separator", "\t", &database, sql])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.split('\t').map(str::to_string).collect())
        .collect()
}

// ---- Display helpers ---------------------------------------------------

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_secs())
        .unwrap_or(0)
}

fn age(seconds: u64) -> String {
    if seconds < 60 {
        "now".to_string()
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3600)
    } else if seconds < 86_400 * 30 {
        format!("{}d", seconds / 86_400)
    } else {
        format!("{}mo", seconds / (86_400 * 30))
    }
}

/// Home becomes `~`; a path four or more components deep keeps only its last
/// two, so the title still has room on the same row.
fn short_directory(directory: &str, home: Option<&Path>) -> String {
    let mut value = directory.to_string();
    if let Some(home) = home {
        let home = home.to_string_lossy();
        if value == home {
            value = "~".to_string();
        } else if let Some(rest) = value.strip_prefix(&*format!("{home}/")) {
            value = format!("~/{rest}");
        }
    }
    let parts: Vec<&str> = value
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() > 3 {
        format!("…/{}", parts[parts.len() - 2..].join("/"))
    } else {
        value
    }
}

fn truncate(text: &mut String, max: usize) {
    if text.chars().count() > max {
        let cut: String = text.chars().take(max - 1).collect();
        *text = format!("{cut}…");
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|home| !home.as_os_str().is_empty())
}

fn expand_home(value: &str, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = value.strip_prefix("~/")
        && let Some(home) = home
    {
        return home.join(rest);
    }
    PathBuf::from(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(
        harness: Harness,
        id: &str,
        directory: &str,
        title: &str,
        updated: u64,
    ) -> PastSession {
        PastSession {
            harness,
            id: id.to_string(),
            directory: directory.to_string(),
            title: title.to_string(),
            updated,
        }
    }

    fn temp_root() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "berth-sessions-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn given_a_compact_json_line_then_the_value_is_unescaped() {
        let line = br#"{"cwd":"/Users/a/b","aiTitle":"Fix \"quoted\" thing"}"#;
        assert_eq!(
            first_json_string(line, "cwd").as_deref(),
            Some("/Users/a/b")
        );
        assert_eq!(
            first_json_string(line, "aiTitle").as_deref(),
            Some("Fix \"quoted\" thing")
        );
        assert_eq!(first_json_string(line, "missing"), None);
    }

    #[test]
    fn given_a_windows_path_then_the_escaped_backslashes_are_unescaped() {
        let line = br#"{"cwd":"C:\\Users\\me\\proj"}"#;
        assert_eq!(
            first_json_string(line, "cwd").as_deref(),
            Some(r"C:\Users\me\proj")
        );
    }

    #[test]
    fn given_a_stored_row_then_the_four_columns_parse_in_order() {
        let rows = vec![vec![
            "1700000000".to_string(),
            "/tmp/a".to_string(),
            "some title".to_string(),
            "ses_1".to_string(),
        ]];
        let parsed = parse_columns(&rows, Harness::Opencode);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "ses_1");
        assert_eq!(parsed[0].updated, 1_700_000_000);
    }

    #[test]
    fn given_a_harness_then_the_resume_command_matches_the_cli() {
        assert_eq!(Harness::Claude.resume_command("abc"), "claude --resume abc");
        assert_eq!(
            Harness::Copilot.resume_command("abc"),
            "copilot --resume abc"
        );
        assert_eq!(
            Harness::Opencode.resume_command("ses_1"),
            "opencode --session ses_1"
        );
        assert_eq!(
            Harness::CommandCode.resume_command("abc"),
            "cmd --resume abc"
        );
    }

    #[test]
    fn given_an_id_with_metacharacters_then_it_is_not_safe() {
        assert!(session(Harness::Claude, "abc-123_x", "/tmp", "", 0).has_safe_id());
        assert!(!session(Harness::Claude, "x;rm -rf ~", "/tmp", "", 0).has_safe_id());
        assert!(!session(Harness::Claude, "", "/tmp", "", 0).has_safe_id());
    }

    #[test]
    fn given_a_session_then_the_menu_row_reads_age_harness_directory_title() {
        let row = session(
            Harness::Claude,
            "abc",
            "/Users/me/projects/berth2",
            "Sessions menu",
            1_700_000_000,
        );
        assert_eq!(
            row.menu_label_at(1_700_000_000 + 3 * 3600, Some(Path::new("/Users/me"))),
            "3h  ✦ claude  ~/projects/berth2  Sessions menu"
        );
    }

    #[test]
    fn given_a_deep_directory_then_only_the_last_two_components_show() {
        assert_eq!(
            short_directory("/Users/me/a/b/c/d", Some(Path::new("/Users/me"))),
            "…/c/d"
        );
        assert_eq!(
            short_directory("/Users/me", Some(Path::new("/Users/me"))),
            "~"
        );
        assert_eq!(short_directory(r"C:\Users\me\a\b\c", None), "…/b/c");
    }

    #[test]
    fn given_claude_files_then_the_newest_wins_and_titles_are_read() {
        let root = temp_root();
        let projects = root.join("claude");
        for (project, name, title, modified) in
            [("a", "old", "older", 1_000), ("b", "new", "newer", 2_000)]
        {
            let dir = projects.join(project);
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join(format!("{name}.jsonl"));
            let line = serde_json::json!({
                "type": "summary",
                "cwd": root.display().to_string(),
                "aiTitle": title,
            });
            fs::write(&file, format!("{line}\n")).unwrap();
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(modified))
                .unwrap();
        }
        let sources = Sources {
            claude_projects: Some(projects),
            ..Sources::default()
        };
        let rows = recent_from(&sources, 5);
        assert_eq!(
            rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            ["new", "old"]
        );
        assert_eq!(rows[0].title, "newer");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn given_a_session_whose_directory_is_gone_then_it_is_skipped() {
        let root = temp_root();
        let projects = root.join("claude");
        let dir = projects.join("a");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("gone.jsonl"),
            "{\"cwd\":\"/nope/missing\",\"aiTitle\":\"gone\"}\n",
        )
        .unwrap();
        let sources = Sources {
            claude_projects: Some(projects),
            ..Sources::default()
        };
        assert!(recent_from(&sources, 5).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn given_command_code_files_then_the_meta_title_is_read() {
        let root = temp_root();
        let projects = root.join("cmd");
        let dir = projects.join("p1");
        fs::create_dir_all(&dir).unwrap();
        let line = serde_json::json!({"cwd": root.display().to_string()});
        fs::write(dir.join("sess-1.jsonl"), format!("{line}\n")).unwrap();
        fs::write(
            dir.join("sess-1.meta.json"),
            "{\"title\":\"Command Code work\"}",
        )
        .unwrap();
        fs::write(dir.join("sess-1.checkpoints.jsonl"), format!("{line}\n")).unwrap();
        let sources = Sources {
            command_code_projects: Some(projects),
            ..Sources::default()
        };
        let rows = recent_from(&sources, 5);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].harness, Harness::CommandCode);
        assert_eq!(rows[0].title, "Command Code work");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn given_a_declared_source_map_then_environment_overrides_win() {
        let mut vars = BTreeMap::new();
        vars.insert("CLAUDE_CONFIG_DIR".to_string(), "/tmp/cfg".to_string());
        vars.insert("XDG_DATA_HOME".to_string(), "/tmp/data".to_string());
        let sources = Sources::from_map(&vars);
        assert_eq!(
            sources.claude_projects,
            Some(PathBuf::from("/tmp/cfg/projects"))
        );
        assert_eq!(
            sources.opencode_database,
            Some(PathBuf::from("/tmp/data/opencode/opencode.db"))
        );
    }
}
