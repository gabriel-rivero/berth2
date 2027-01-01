//! Audit trail for the socket server.
//!
//! One NDJSON record per request. A record names the client and the outcome;
//! it never carries request params, tokens or screen text.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// One audited request outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    pub ts: String,
    pub client_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    pub method: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

struct State {
    path: PathBuf,
    file: Option<File>,
    failed: bool,
}

/// Appends NDJSON audit records to one file. A write failure is reported once
/// on stderr and never takes the server down.
pub struct AuditSink {
    state: Mutex<State>,
}

impl AuditSink {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            state: Mutex::new(State {
                path: path.into(),
                file: None,
                failed: false,
            }),
        }
    }

    /// Append one record. Errors are logged once and the trail is disabled for
    /// this server rather than failing requests.
    pub fn record(&self, record: &AuditRecord) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.failed {
            return;
        }
        if state.file.is_none() {
            if let Some(parent) = state.path.parent()
                && !parent.as_os_str().is_empty()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                eprintln!("berth-server: audit {}: {error}", state.path.display());
                state.failed = true;
                return;
            }
            let opened = {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    OpenOptions::new()
                        .create(true)
                        .append(true)
                        .mode(0o600)
                        .open(&state.path)
                }
                #[cfg(not(unix))]
                {
                    OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&state.path)
                }
            };
            match opened {
                Ok(file) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
                    }
                    state.file = Some(file);
                }
                Err(error) => {
                    eprintln!("berth-server: audit {}: {error}", state.path.display());
                    state.failed = true;
                    return;
                }
            }
        }
        let Ok(line) = serde_json::to_string(record) else {
            return;
        };
        let Some(file) = state.file.as_mut() else {
            return;
        };
        if let Err(error) = writeln!(file, "{line}") {
            eprintln!("berth-server: audit {}: {error}", state.path.display());
            state.failed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_append_as_ndjson_and_create_the_parent_directory() {
        let dir = std::env::temp_dir().join(format!(
            "berth-audit-{}-{}",
            std::process::id(),
            berth_core::time::now_ms()
        ));
        let path = dir.join("logs/audit.ndjson");
        let sink = AuditSink::new(&path);
        let record = AuditRecord {
            ts: berth_core::time::rfc3339(1_700_000_000_000),
            client_id: 1,
            client_name: Some("berth-cli".into()),
            client_version: Some("0.33.0".into()),
            uid: Some(1000),
            method: "workspace.list".into(),
            ok: true,
            error_code: None,
        };
        sink.record(&record);
        sink.record(&AuditRecord {
            ok: false,
            method: "workspace.create".into(),
            error_code: Some("permission_denied".into()),
            ..record
        });

        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<AuditRecord> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].method, "workspace.list");
        assert!(lines[0].ok);
        assert_eq!(lines[0].client_name.as_deref(), Some("berth-cli"));
        assert_eq!(lines[1].error_code.as_deref(), Some("permission_denied"));
        assert!(!lines[1].ok);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
