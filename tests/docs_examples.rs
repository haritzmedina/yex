use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn extract_toml_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut in_toml = false;
    let mut current = String::new();

    for line in markdown.lines() {
        let trimmed = line.trim();
        if !in_toml {
            if trimmed == "```toml" {
                in_toml = true;
                current.clear();
            }
        } else if trimmed == "```" {
            in_toml = false;
            blocks.push(current.clone());
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    blocks
}

fn extract_placeholders(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        if let Some(end) = after.find('}') {
            found.push(&after[..end]);
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    found
}

#[test]
fn all_documented_toml_examples_parse_and_use_valid_schema() {
    let root = repo_root();
    let files = [
        "llms.txt",
        "docs/configuration.md",
        "docs/custom-integrations.md",
    ];
    let allowed_kinds = HashSet::from(["executable", "terminal", "uri"]);
    let allowed_targets = HashSet::from([
        "file",
        "folder",
        "background",
        "folder_or_background",
        "both",
    ]);
    let allowed_placeholders = HashSet::from([
        "path",
        "dir",
        "name",
        "path_unix",
        "dir_unix",
        "path_url",
        "dir_url",
    ]);

    let mut total_blocks = 0usize;
    let mut total_custom = 0usize;

    for rel in files {
        let path = root.join(rel);
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let blocks = extract_toml_blocks(&content);
        assert!(!blocks.is_empty(), "expected at least one toml block in {rel}");

        for (idx, block) in blocks.iter().enumerate() {
            total_blocks += 1;
            let value: toml::Value = toml::from_str(block).unwrap_or_else(|err| {
                panic!("invalid TOML in {rel} block #{idx}: {err}\n---\n{block}")
            });

            if let Some(items) = value.get("custom_integrations").and_then(|v| v.as_array()) {
                for (entry_idx, item) in items.iter().enumerate() {
                    total_custom += 1;
                    let table = item.as_table().unwrap_or_else(|| {
                        panic!("{rel} block #{idx} custom_integrations[{entry_idx}] is not a table")
                    });
                    let name = table
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    let command = table
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    assert!(!name.trim().is_empty(), "{rel} block #{idx} entry #{entry_idx}: empty name");
                    assert!(
                        !command.trim().is_empty(),
                        "{rel} block #{idx} entry #{entry_idx}: empty command"
                    );

                    if let Some(kind) = table.get("kind").and_then(|v| v.as_str()) {
                        assert!(
                            allowed_kinds.contains(kind),
                            "{rel} block #{idx} entry #{entry_idx}: invalid kind '{kind}'"
                        );
                    }
                    if let Some(target) = table.get("target").and_then(|v| v.as_str()) {
                        assert!(
                            allowed_targets.contains(target),
                            "{rel} block #{idx} entry #{entry_idx}: invalid target '{target}'"
                        );
                    }

                    for ph in extract_placeholders(command) {
                        assert!(
                            allowed_placeholders.contains(ph),
                            "{rel} block #{idx} entry #{entry_idx}: unknown placeholder '{{{ph}}}' in command"
                        );
                    }
                    if let Some(args) = table.get("args").and_then(|v| v.as_array()) {
                        for arg in args {
                            let s = arg.as_str().expect("args entries must be strings");
                            for ph in extract_placeholders(s) {
                                assert!(
                                    allowed_placeholders.contains(ph),
                                    "{rel} block #{idx} entry #{entry_idx}: unknown placeholder '{{{ph}}}' in arg '{s}'"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    assert!(total_blocks >= 8, "expected >= 8 TOML blocks, got {total_blocks}");
    assert!(total_custom >= 10, "expected >= 10 custom_integrations examples, got {total_custom}");
}

#[test]
fn all_relative_markdown_links_resolve_to_existing_files() {
    let root = repo_root();
    let files = [
        "README.md",
        "llms.txt",
        "docs/guide.md",
        "docs/configuration.md",
        "docs/custom-integrations.md",
        "docs/cli.md",
    ];

    for rel in files {
        let file_path = root.join(rel);
        let base_dir = file_path.parent().unwrap_or(Path::new("."));
        let content = fs::read_to_string(&file_path)
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));

        let mut rest = content.as_str();
        while let Some(open) = rest.find("](") {
            let after = &rest[open + 2..];
            let Some(close) = after.find(')') else {
                break;
            };
            let target = after[..close].trim();
            rest = &after[close + 1..];

            if target.is_empty()
                || target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with('#')
                || target.starts_with("mailto:")
            {
                continue;
            }
            let path_part = target.split('#').next().unwrap_or(target);
            if path_part.is_empty() {
                continue;
            }
            let resolved = base_dir.join(path_part);
            assert!(
                resolved.exists(),
                "broken relative link '{target}' in {rel} (resolved: {})",
                resolved.display()
            );
        }
    }
}
