//! Known agent CLIs as data, not code paths. Agent ecosystems change monthly;
//! this table is meant to be edited, and nothing else should need to be.

/// A provider is a static table entry, never deserialized from the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub display: &'static str,
    /// Process names or argv tokens that identify this provider.
    pub aliases: &'static [&'static str],
    /// Resume command; `{ref}` is replaced by the session reference.
    pub resume: &'static [&'static str],
    /// Flags that start this CLI with permission checks off, appended by
    /// `berth run --bypass`.
    pub bypass: &'static [&'static str],
    /// Whether this provider can be resumed by argument alone.
    pub resumable: bool,
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: "claude-code",
        display: "Claude Code",
        aliases: &["claude", "claude-code"],
        resume: &["claude", "--resume", "{ref}"],
        bypass: &["--dangerously-skip-permissions"],
        resumable: true,
    },
    Provider {
        id: "codex",
        display: "Codex",
        aliases: &["codex", "codex-cli"],
        resume: &["codex", "resume", "{ref}"],
        bypass: &["--dangerously-bypass-approvals-and-sandbox"],
        resumable: true,
    },
    Provider {
        id: "opencode",
        display: "opencode",
        aliases: &["opencode"],
        resume: &["opencode", "--session", "{ref}"],
        bypass: &["--auto"],
        resumable: true,
    },
    Provider {
        id: "copilot",
        display: "GitHub Copilot",
        aliases: &["copilot", "copilot-cli"],
        resume: &["copilot", "--resume", "{ref}"],
        bypass: &["--allow-all"],
        resumable: true,
    },
    Provider {
        id: "command-code",
        display: "Command Code",
        // The CLI is `cmd` on Unix, `cmdc` on Windows (where `cmd` is the
        // built-in shell), and `command-code` everywhere.
        aliases: &["cmd", "cmdc", "command-code"],
        resume: &["command-code", "--resume", "{ref}"],
        bypass: &["--yolo"],
        resumable: true,
    },
    Provider {
        id: "gemini",
        display: "Gemini CLI",
        aliases: &["gemini", "gemini-cli"],
        resume: &["gemini", "--resume", "{ref}"],
        bypass: &["--approval-mode=yolo"],
        resumable: true,
    },
    Provider {
        id: "cursor",
        display: "Cursor CLI",
        // Only the agent binary, never `cursor`, which opens the editor.
        aliases: &["cursor-agent"],
        resume: &["cursor-agent", "--resume", "{ref}"],
        bypass: &["--force"],
        resumable: true,
    },
    Provider {
        id: "amp",
        display: "Amp",
        aliases: &["amp"],
        resume: &["amp", "threads", "continue", "{ref}"],
        bypass: &["--dangerously-allow-all"],
        resumable: true,
    },
    Provider {
        id: "custom",
        display: "Custom",
        aliases: &[],
        resume: &[],
        bypass: &[],
        resumable: false,
    },
];

pub fn by_id(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

fn normalize(token: &str) -> String {
    let base = token.rsplit('/').next().unwrap_or(token);
    base.trim_end_matches(".exe")
        .to_ascii_lowercase()
        .replace(' ', "-")
}

/// Detect a provider from a process name and argv, best effort.
///
/// Checked in order: `comm`, then the first few argv entries. Matching is on
/// whole tokens and on `token-<suffix>` (e.g. `claude-teams`), never substrings
/// of unrelated words.
pub fn detect(comm: Option<&str>, argv: &[String]) -> Option<&'static Provider> {
    let mut candidates: Vec<String> = Vec::with_capacity(5);
    if let Some(c) = comm {
        candidates.push(normalize(c));
    }
    for a in argv.iter().take(4) {
        candidates.push(normalize(a));
    }

    for candidate in &candidates {
        for p in PROVIDERS.iter().filter(|p| !p.aliases.is_empty()) {
            for alias in p.aliases {
                // `cmd` is the Windows command shell, not the Command Code CLI.
                if cfg!(windows) && *alias == "cmd" {
                    continue;
                }
                if candidate == alias
                    || candidate.starts_with(&format!("{alias}-"))
                    || candidate == &format!("{alias}.js")
                {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Extra arguments from a saved launch command: everything after the program,
/// minus the provider's own resume flag. A resumed launch keeps flags such as
/// `--allow-dangerously-skip-permissions` or `--model`.
pub fn launch_args(provider: &Provider, argv: &[String]) -> Vec<String> {
    let resume_flag = provider
        .resume
        .iter()
        .position(|token| *token == "{ref}")
        .and_then(|index| index.checked_sub(1))
        .map(|index| provider.resume[index]);
    let runtime_hosted = argv
        .first()
        .is_some_and(|first| matches!(normalize(first).as_str(), "node" | "bun" | "deno"));
    let mut out = Vec::new();
    let mut skip_value = false;
    for (index, arg) in argv.iter().enumerate().skip(1) {
        if skip_value {
            skip_value = false;
            continue;
        }
        // A runtime-hosted CLI carries its script path as the second token.
        if index == 1 && (runtime_hosted || is_provider_program(provider, arg)) {
            continue;
        }
        if Some(arg.as_str()) == resume_flag {
            skip_value = true;
            continue;
        }
        out.push(arg.clone());
    }
    out
}

fn is_provider_program(provider: &Provider, token: &str) -> bool {
    let base = normalize(token);
    provider.aliases.iter().any(|alias| {
        base == *alias
            || base == format!("{alias}.js")
            || base == format!("{alias}.mjs")
            || base == format!("{alias}.cjs")
    })
}

/// Add the provider's permission-bypass flags to a launch command. A provider
/// with no bypass keeps its command verbatim, never silently altered.
pub fn with_bypass(provider: &Provider, argv: &[String]) -> Vec<String> {
    let mut out = argv.to_vec();
    if out.is_empty() || provider.bypass.is_empty() {
        return out;
    }
    // A command that already names the flag keeps the user's spelling.
    let already = out
        .iter()
        .any(|arg| provider.bypass.iter().any(|flag| flag == arg));
    if !already {
        out.extend(provider.bypass.iter().map(|flag| flag.to_string()));
    }
    out
}

/// Build the resume argv for a provider, preserving extra flags.
pub fn resume_argv(
    provider: &Provider,
    session_ref: Option<&str>,
    extra: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = provider
        .resume
        .iter()
        .map(|s| match session_ref {
            Some(r) => s.replace("{ref}", r),
            None => s.to_string(),
        })
        .filter(|s| !s.is_empty())
        .collect();
    out.retain(|t| t != "{ref}");
    out.extend(extra.iter().cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn detects_claude_by_process_name() {
        let p = detect(Some("claude"), &[]).unwrap();
        assert_eq!(p.id, "claude-code");
    }

    #[test]
    fn detects_node_hosted_claude_by_argv() {
        let p = detect(Some("node"), &argv(&["node", "/usr/local/bin/claude"])).unwrap();
        assert_eq!(p.id, "claude-code");
    }

    #[test]
    fn detects_suffixed_builds() {
        assert_eq!(detect(Some("claude-teams"), &[]).unwrap().id, "claude-code");
        assert_eq!(detect(Some("opencode"), &[]).unwrap().id, "opencode");
        assert_eq!(detect(Some("copilot"), &[]).unwrap().id, "copilot");
    }

    #[test]
    fn detects_command_code_by_every_alias() {
        assert_eq!(detect(Some("cmdc"), &[]).unwrap().id, "command-code");
        assert_eq!(
            detect(Some("command-code"), &[]).unwrap().id,
            "command-code"
        );
        if cfg!(not(windows)) {
            assert_eq!(
                detect(Some("node"), &argv(&["node", "/usr/local/bin/cmd"]))
                    .unwrap()
                    .id,
                "command-code"
            );
        }
    }

    #[test]
    fn the_short_cmd_alias_is_not_used_on_windows() {
        let detected = detect(Some("cmd.exe"), &[]).map(|p| p.id);
        if cfg!(windows) {
            assert_eq!(detected, None, "cmd.exe must not look like an agent");
        } else {
            assert_eq!(detected, Some("command-code"));
        }
    }

    #[test]
    fn detects_gemini_cursor_agent_and_amp() {
        assert_eq!(detect(Some("gemini"), &[]).unwrap().id, "gemini");
        assert_eq!(
            detect(Some("node"), &argv(&["node", "/usr/local/bin/gemini"]))
                .unwrap()
                .id,
            "gemini"
        );
        assert_eq!(detect(Some("cursor-agent"), &[]).unwrap().id, "cursor");
        assert_eq!(detect(Some("amp"), &[]).unwrap().id, "amp");
    }

    #[test]
    fn the_cursor_editor_is_not_an_agent() {
        // `cursor` opens the editor; only the CLI binary reports a session.
        assert!(detect(Some("cursor"), &argv(&["cursor", "."])).is_none());
    }

    #[test]
    fn given_a_newer_provider_then_its_resume_and_bypass_are_pinned() {
        let gemini = by_id("gemini").unwrap();
        assert_eq!(
            resume_argv(gemini, Some("s1"), &[]),
            argv(&["gemini", "--resume", "s1"])
        );
        assert_eq!(
            with_bypass(gemini, &argv(&["gemini"])),
            argv(&["gemini", "--approval-mode=yolo"])
        );
        let cursor = by_id("cursor").unwrap();
        assert_eq!(
            resume_argv(cursor, Some("c1"), &[]),
            argv(&["cursor-agent", "--resume", "c1"])
        );
        assert_eq!(
            with_bypass(cursor, &argv(&["cursor-agent"])),
            argv(&["cursor-agent", "--force"])
        );
        let amp = by_id("amp").unwrap();
        assert_eq!(
            resume_argv(amp, Some("T-1"), &[]),
            argv(&["amp", "threads", "continue", "T-1"])
        );
        assert_eq!(
            with_bypass(amp, &argv(&["amp"])),
            argv(&["amp", "--dangerously-allow-all"])
        );
    }

    #[test]
    fn does_not_match_unrelated_words() {
        assert!(detect(Some("node"), &argv(&["node", "server.js"])).is_none());
        assert!(detect(Some("claude-notes-tool"), &[]).is_some()); // known tradeoff, documented
        assert!(detect(Some("vim"), &argv(&["vim", "claude.md"])).is_none());
    }

    #[test]
    fn resume_templates() {
        let p = by_id("claude-code").unwrap();
        let out = resume_argv(p, Some("8f1c"), &["--verbose".to_string()]);
        assert_eq!(out, vec!["claude", "--resume", "8f1c", "--verbose"]);
        let c = by_id("copilot").unwrap();
        assert_eq!(
            resume_argv(c, Some("9a2b"), &[]),
            vec!["copilot", "--resume", "9a2b"]
        );
        let cc = by_id("command-code").unwrap();
        assert_eq!(
            resume_argv(cc, Some("sess-1"), &[]),
            vec!["command-code", "--resume", "sess-1"]
        );
    }

    #[test]
    fn launch_args_keep_provider_flags_and_drop_the_resume_pair() {
        let claude = by_id("claude-code").unwrap();
        let saved = argv(&[
            "/usr/local/bin/claude",
            "--allow-dangerously-skip-permissions",
            "--resume",
            "old-id",
            "--model",
            "opus",
        ]);
        assert_eq!(
            launch_args(claude, &saved),
            argv(&["--allow-dangerously-skip-permissions", "--model", "opus"])
        );
    }

    #[test]
    fn launch_args_skip_a_node_hosted_script_path() {
        let claude = by_id("claude-code").unwrap();
        let saved = argv(&[
            "node",
            "/usr/local/lib/node_modules/claude/cli.js",
            "--allow-dangerously-skip-permissions",
        ]);
        assert_eq!(
            launch_args(claude, &saved),
            argv(&["--allow-dangerously-skip-permissions"])
        );
    }

    #[test]
    fn launch_args_ignore_a_plain_program_name() {
        let opencode = by_id("opencode").unwrap();
        assert!(launch_args(opencode, &argv(&["opencode"])).is_empty());
    }

    #[test]
    fn resume_with_extras_appends_them_after_the_template() {
        let claude = by_id("claude-code").unwrap();
        let extras = argv(&["--allow-dangerously-skip-permissions"]);
        assert_eq!(
            resume_argv(claude, Some("sess-1"), &extras),
            argv(&[
                "claude",
                "--resume",
                "sess-1",
                "--allow-dangerously-skip-permissions"
            ])
        );
    }

    #[test]
    fn resume_without_ref_drops_placeholder() {
        let p = by_id("opencode").unwrap();
        assert_eq!(resume_argv(p, None, &[]), vec!["opencode", "--session"]);
        let c = by_id("custom").unwrap();
        assert!(resume_argv(c, None, &[]).is_empty());
    }

    #[test]
    fn given_every_resumable_provider_then_it_has_a_bypass_flag() {
        for provider in PROVIDERS.iter().filter(|p| p.resumable) {
            assert!(
                !provider.bypass.is_empty(),
                "{} has no bypass flag",
                provider.id
            );
        }
    }

    #[test]
    fn given_a_launch_then_bypass_appends_the_provider_flags() {
        let claude = by_id("claude-code").unwrap();
        assert_eq!(
            with_bypass(claude, &argv(&["claude"])),
            argv(&["claude", "--dangerously-skip-permissions"])
        );
        let cmd = by_id("command-code").unwrap();
        assert_eq!(with_bypass(cmd, &argv(&["cmd"])), argv(&["cmd", "--yolo"]));
    }

    #[test]
    fn given_bypass_already_spelled_out_then_it_is_not_duplicated() {
        let claude = by_id("claude-code").unwrap();
        let saved = argv(&["claude", "--dangerously-skip-permissions"]);
        assert_eq!(with_bypass(claude, &saved), saved);
    }

    #[test]
    fn given_no_command_or_no_bypass_then_bypass_leaves_it_alone() {
        let claude = by_id("claude-code").unwrap();
        assert!(with_bypass(claude, &[]).is_empty());
        let custom = by_id("custom").unwrap();
        assert_eq!(with_bypass(custom, &argv(&["/bin/sh"])), argv(&["/bin/sh"]));
    }
}
