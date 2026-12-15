//! `berth skills install|print`, the skill a harness needs to drive Berth.
//!
//! Hooks tell Berth what a harness is doing; a skill tells the harness what
//! Berth can do. The text below is the whole feature, so it is written once
//! here and installed per harness.

use std::path::{Path, PathBuf};

/// Directory name, frontmatter `name`, and the file every harness reads.
pub const SKILL_NAME: &str = "berth-terminal-control";

const DESCRIPTION: &str = "Drive a running Berth terminal from the shell: inspect workspaces and agents, open tabs and panes in the current workspace, hand work to another interactive agent without stealing focus, wait on it, and read its screen back. Use when asked to open a tab or pane, delegate work to another terminal agent, or find out what the terminals are doing.";

const BODY: &str = r#"# Berth terminal control

Berth spawns every pane with `BERTH_SURFACE_ID`, `BERTH_WORKSPACE_ID`,
`BERTH_SOCKET_PATH` and `BERTH_TOKEN` in the environment, so the `berth` CLI
drives the running instance from inside a pane. Run `berth help` for the full
list of verbs.

## Orient

```sh
berth ls --json      # workspaces, surfaces, agents
berth agents         # name, state, provider, detail
berth working        # "2 working · 1 needs you", for this workspace
berth active         # the surface the user is looking at
echo "$BERTH_SURFACE_ID $BERTH_WORKSPACE_ID"
```

Before restarting the terminal or asking the user to, run `berth working`: a
non-zero working count means an agent (or its sub-agents) is mid-task.

## Delegate to another interactive agent

This is the point of the skill: a sibling tab the user can watch and steer is
better than a sub-agent they cannot.

```sh
berth run --name TASK --no-focus --bypass --workspace "$BERTH_WORKSPACE_ID" -- claude
```

`run` prints the new surface id. `--no-focus` leaves the user on their tab;
`--workspace` keeps the sibling in this workspace instead of wherever the
selection happens to be. Then hand it the work:

```sh
berth send <surface> "Review src/auth.rs and report findings."
berth send-key <surface> enter
```

`send` writes bytes with no trailing newline, so the `enter` is a separate call.

Always pass `--bypass`. A sibling exists to finish the task without someone
watching it, and without the flag it stops on the first permission prompt with
nobody to answer. `--bypass` appends the provider's own bypass flag
(`--dangerously-skip-permissions` for claude, `--yolo` for cmd, and so on), so
the same line works for every harness; it is refused for a provider Berth has no
flag for. The child inherits the launch command, so the bypass survives a
restart of Berth.

## Watch and collect

```sh
berth wait <surface> --until done,errored --timeout 600000   # block until it finishes
berth read <surface>              # current screen
berth read <surface> --scrollback --max-bytes 65536
berth agents                      # cheap poll: state of every agent
```

`berth wait` exits 0 with the state it reached, or 2 on `--timeout`, so a shell
can tell "not yet" from "failed"; pass `--children all` to wait on everything
the agent started. Do not poll in a loop and do not run `berth events` in the
foreground — it streams until interrupted.

## Steer

```sh
berth send <surface> "also check the tests"
berth send-key <surface> enter
berth send-key <surface> esc        # also ctrl-c, tab, up, down, …
berth agent-set --surface <surface> --state working --detail "reviewing"
berth notify "review done" --level info --body "src/auth.rs"
```

## Report back to the agent that started you

A child launched with `berth run` carries a parent link. Report progress in one
line instead of leaving the parent to guess:

```sh
berth report "tests pass on the branch" --agent "$BERTH_AGENT_ID"
berth inbox --agent "$BERTH_AGENT_ID" --limit 20   # what happened so far
```

## Arrange

```sh
berth new-tab                # in my pane and my directory
berth split <surface> --direction right
berth focus-pane <pane>      # only when the user asked to look at it
berth zoom <pane_or_surface> [--off]
berth broadcast on|off
berth close-surface <surface>
```

## Rules

- Do not focus, zoom or broadcast into a pane the user is working in unless
  they asked. Background work uses `--no-focus`.
- Only type into a surface you created, or one the user pointed you at.
- Always pass `--workspace "$BERTH_WORKSPACE_ID"` when delegating, so the
  sibling lands next to you.
- Quote anything you pass to `send`; it is written verbatim.
- Close the tabs you opened when the work is collected.
"#;

/// Where each harness looks for a user-scope skill.
fn skill_path(target: &str, home: &Path) -> Option<PathBuf> {
    let dir = match target {
        "claude" => home.join(".claude/skills"),
        "opencode" => home.join(".config/opencode/skills"),
        "copilot" => home.join(".copilot/skills"),
        "cmd" => home.join(".commandcode/skills"),
        "gemini" => home.join(".gemini/skills"),
        "cursor" => home.join(".cursor/skills"),
        "amp" => home.join(".config/agents/skills"),
        _ => return None,
    };
    Some(dir.join(SKILL_NAME).join("SKILL.md"))
}

pub const TARGETS: &[&str] = &[
    "claude", "opencode", "copilot", "cmd", "gemini", "cursor", "amp",
];

/// The document installed for one target.
pub fn document() -> String {
    format!("---\nname: {SKILL_NAME}\ndescription: \"{DESCRIPTION}\"\n---\n\n{BODY}")
}

fn resolve_targets(target: &str) -> Result<Vec<&'static str>, String> {
    match target {
        "all" => Ok(TARGETS.to_vec()),
        other => TARGETS
            .iter()
            .copied()
            .find(|t| *t == other)
            .map(|t| vec![t])
            .ok_or_else(|| format!("skills: target must be {}, or all", TARGETS.join(", "))),
    }
}

pub fn install(target: &str, home: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut written = Vec::new();
    for name in resolve_targets(target)? {
        let path =
            skill_path(name, home).ok_or_else(|| format!("skills: unknown target {name}"))?;
        crate::write_atomic(&path, &document())?;
        written.push((name.to_string(), path));
    }
    Ok(written)
}

pub fn print(target: &str) -> Result<Vec<(String, String)>, String> {
    let doc = document();
    Ok(resolve_targets(target)?
        .into_iter()
        .map(|name| (name.to_string(), doc.clone()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A skill the harness cannot parse is worse than none: it is discovered,
    /// then skipped silently.
    fn frontmatter_is_valid(doc: &str) -> bool {
        let name = format!("name: {SKILL_NAME}");
        doc.starts_with("---\n") && doc.contains(&name) && doc.contains("description: \"")
    }

    #[test]
    fn given_the_document_then_frontmatter_names_the_directory() {
        let doc = document();
        assert!(frontmatter_is_valid(&doc), "{doc}");
        assert!(doc.contains(&format!("name: {SKILL_NAME}")));
        // A real path, not a symlink into the user's allowlist-managed store.
        assert!(
            !skill_path("cmd", Path::new("/home/x"))
                .unwrap()
                .to_string_lossy()
                .contains(".agents/skills")
        );
    }

    #[test]
    fn given_the_document_then_the_description_quotes_its_colons() {
        // Command Code drops a skill whose YAML value holds an unquoted ": ".
        let line = document()
            .lines()
            .find(|l| l.starts_with("description:"))
            .expect("description line")
            .to_string();
        let value = line.trim_start_matches("description:").trim();
        assert!(value.starts_with('"') && value.ends_with('"'), "{line}");
    }

    /// Every `berth <verb>` the skill tells an agent to run must exist in the
    /// CLI's own usage text, so the two cannot drift apart.
    #[test]
    fn given_the_skill_then_every_verb_it_names_is_in_the_cli_usage() {
        let usage = crate::USAGE;
        let mut missing = Vec::new();
        let mut index = 0;
        while let Some(found) = BODY[index..].find("berth ") {
            let start = index + found + "berth ".len();
            let end = BODY[start..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                .map(|offset| start + offset)
                .unwrap_or(BODY.len());
            let verb = &BODY[start..end];
            index = end;
            if verb.is_empty() || verb.starts_with('$') {
                continue;
            }
            let line = format!("berth {verb}");
            if !usage.contains(&line) {
                missing.push(verb.to_string());
            }
        }
        assert!(missing.is_empty(), "verbs missing from USAGE: {missing:?}");
    }

    #[test]
    fn given_all_then_install_targets_are_the_seven_harnesses() {
        assert_eq!(resolve_targets("all").unwrap().len(), 7);
        assert!(resolve_targets("codex").is_err());
        assert_eq!(resolve_targets("cmd").unwrap(), vec!["cmd"]);
    }

    #[test]
    fn given_each_target_then_the_path_stays_under_the_harness_home() {
        let home = PathBuf::from("/home/x");
        for target in TARGETS {
            let path = skill_path(target, &home).unwrap();
            assert!(path.starts_with(&home), "{}", path.display());
            assert!(path.ends_with(format!("{SKILL_NAME}/SKILL.md")));
        }
        assert!(skill_path("codex", &home).is_none());
    }

    #[test]
    fn given_print_all_then_every_harness_gets_the_same_document() {
        let printed = print("all").unwrap();
        assert_eq!(printed.len(), 7);
        assert!(printed.iter().all(|(_, doc)| doc == &document()));
    }

    #[test]
    fn install_writes_one_file_per_target() {
        let home = std::env::temp_dir().join(format!("berth-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let written = install("all", &home).unwrap();
        assert_eq!(written.len(), 7);
        for (_, path) in &written {
            assert!(path.is_file(), "{}", path.display());
            assert_eq!(std::fs::read_to_string(path).unwrap(), document());
        }
        // Idempotent: installing twice leaves the same single file.
        let again = install("all", &home).unwrap();
        assert_eq!(again.len(), 7);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn install_rejects_an_unknown_target() {
        let home = PathBuf::from("/home/x");
        assert!(install("codex", &home).is_err());
    }
}
