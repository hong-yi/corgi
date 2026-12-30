//! The personas a lead agent's workers take on: scout, fixer, builder, designer, reviewer and
//! shipper. They're this repository's own `.claude/agents/` files, built in, and written out for
//! the agents as a Claude Code plugin: a folder with a manifest and the files. A file of the same
//! name in a project's `.claude/agents/`, or in `~/.claude/agents/`, wins over the one here:
//! Claude Code sees to that itself, and a Codex worker is told the order (`crate::lead`).

use std::io;
use std::path::{Path, PathBuf};

/// (name, file).
pub const ALL: &[(&str, &str)] = &[
    ("scout", include_str!("../../../.claude/agents/scout.md")),
    ("fixer", include_str!("../../../.claude/agents/fixer.md")),
    ("builder", include_str!("../../../.claude/agents/builder.md")),
    ("designer", include_str!("../../../.claude/agents/designer.md")),
    ("reviewer", include_str!("../../../.claude/agents/reviewer.md")),
    ("shipper", include_str!("../../../.claude/agents/shipper.md")),
];

/// Where corgi keeps its copy. Absolute: agents in other folders are told of it.
pub fn dir() -> PathBuf {
    let dir = crate::paths::state_dir().join("personas");
    std::path::absolute(&dir).unwrap_or(dir)
}

fn manifest() -> String {
    let manifest = serde_json::json!({
        "name": "corgi",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "The personas corgi gives a lead agent's workers. corgi writes this folder again when it differs.",
        "author": {"name": "corgi"},
    });
    format!("{manifest:#}\n")
}

/// Bring the plugin in `dir` up to date. Files that are as they should be aren't touched.
pub fn write(dir: &Path) -> io::Result<()> {
    let put = |path: PathBuf, text: &str| match std::fs::read(&path) {
        Ok(now) if now == text.as_bytes() => Ok(()),
        _ => crate::persist::write_atomic(&path, text.as_bytes()),
    };
    for (name, text) in ALL {
        put(dir.join("agents").join(format!("{name}.md")), text)?;
    }
    put(dir.join(".claude-plugin/plugin.json"), &manifest())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field of the settings between a persona's `---` lines.
    fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
        let (settings, _) = text.strip_prefix("---\n")?.split_once("\n---\n")?;
        settings.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(": "))
    }

    #[test]
    fn every_persona_is_one_claude_can_load() {
        for (name, text) in ALL {
            assert_eq!(field(text, "name"), Some(*name));
            // A colon and a space in the description would end it there, as YAML reads it.
            let about = field(text, "description").unwrap_or_default();
            assert!(!about.is_empty() && !about.contains(": "), "{name}: {about}");
            assert!(field(text, "effort").is_some(), "{name}");
            let (_, body) = text.split_once("\n---\n").unwrap();
            assert!(body.trim().starts_with("You "), "{name}");
        }
        // The whole folder is built in: none was added there and forgotten here.
        let there = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.claude/agents")).unwrap();
        let mut there: Vec<_> = there
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|f| f.ends_with(".md"))
            .collect();
        there.sort();
        let mut here: Vec<_> = ALL.iter().map(|(name, _)| format!("{name}.md")).collect();
        here.sort();
        assert_eq!(there, here);
    }

    #[test]
    fn the_brief_gives_each_persona_its_effort() {
        for agent in crate::lead::AGENTS {
            let line = crate::lead::line(agent, "~/t", Some("/p"));
            for (name, text) in ALL {
                let entry = format!("- {name} (effort {}): ", field(text, "effort").unwrap());
                assert!(line.contains(&entry), "{agent}: {entry}");
            }
        }
    }

    #[test]
    fn the_folder_is_written_refreshed_and_left_alone() {
        let root = std::env::temp_dir().join(format!("corgi personas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("personas");
        let times = || {
            let files = ALL.iter().map(|(n, _)| dir.join(format!("agents/{n}.md")));
            files
                .chain([dir.join(".claude-plugin/plugin.json")])
                .map(|f| std::fs::metadata(f).unwrap().modified().unwrap())
                .collect::<Vec<_>>()
        };
        write(&dir).unwrap();
        for (name, text) in ALL {
            assert_eq!(
                std::fs::read_to_string(dir.join(format!("agents/{name}.md"))).unwrap(),
                *text
            );
        }
        let plugin = std::fs::read(dir.join(".claude-plugin/plugin.json")).unwrap();
        let plugin: serde_json::Value = serde_json::from_slice(&plugin).unwrap();
        assert_eq!(plugin["name"], "corgi");

        let before = times();
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(&dir).unwrap();
        assert_eq!(times(), before, "nothing differed");

        // One changed, one gone: both back, the others as they were.
        std::fs::write(dir.join("agents/scout.md"), "mine").unwrap();
        std::fs::remove_file(dir.join("agents/fixer.md")).unwrap();
        write(&dir).unwrap();
        for (i, (name, text)) in ALL.iter().enumerate() {
            let now = std::fs::read_to_string(dir.join(format!("agents/{name}.md"))).unwrap();
            assert_eq!(now, *text);
            assert_eq!(times()[i] == before[i], !["scout", "fixer"].contains(name), "{name}");
        }
        // No temporary files left.
        assert_eq!(std::fs::read_dir(dir.join("agents")).unwrap().count(), ALL.len());

        // A file where the folder should be: an error, for the caller to go on without.
        std::fs::write(root.join("file"), "").unwrap();
        assert!(write(&root.join("file")).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
