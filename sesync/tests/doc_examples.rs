//! The documentation's examples are code: the JSON fences in `docs/PROTOCOL.md` decode against the
//! wire types, and the configuration example in `README.md` loads through the strict settings
//! parser (an unknown key is refused). A doc that drifts from the code fails here.

use serde_json::Value;
use std::path::{Path, PathBuf};

fn repo_file(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// The contents of every fenced block whose tag is `json` (or untagged). Fences alternate: an
/// opening fence starts a block and the next fence closes it.
fn json_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut inside = false;
    let mut keep = false;
    let mut block = String::new();
    for line in text.lines() {
        let fence = line.trim();
        if fence.starts_with("```") {
            if !inside {
                let tag = fence.trim_start_matches("```").trim();
                keep = tag.is_empty() || tag == "json";
                block.clear();
            } else if keep {
                blocks.push(block.clone());
            }
            inside = !inside;
            continue;
        }
        if inside && keep {
            block.push_str(line);
            block.push('\n');
        }
    }
    blocks
}

#[test]
fn the_protocol_document_examples_decode_against_the_wire_types() {
    let blocks = json_blocks(&repo_file("docs/PROTOCOL.md"));
    assert!(blocks.len() >= 3, "the document carries its examples: {}", blocks.len());
    for block in &blocks {
        let value: Value = serde_json::from_str(block)
            .unwrap_or_else(|e| panic!("a documented example is not JSON ({e}): {block}"));
        // The row example and the register example are the two shapes a client depends on.
        if value.get("revision").is_some() {
            let row: sesync_protocol::registry::MachineRow = serde_json::from_str(block).unwrap();
            assert_eq!(row.machine, "laptop-b");
        } else if value.get("reach").is_some() && value.get("name").is_some() {
            let _: sesync_protocol::registry::RegisterRequest = serde_json::from_str(block).unwrap();
        }
    }
}

#[test]
fn the_readme_configuration_example_loads_with_strict_keys() {
    let readme = repo_file("README.md");
    let block = json_blocks(&readme).into_iter()
        .find(|b| b.contains("\"machine\"")).expect("the README has a machine settings example");
    let dir = std::env::temp_dir().join(format!("sesync-readme-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bridge")).unwrap();
    std::fs::write(dir.join("bridge/settings.json"), &block).unwrap();
    let settings = sesync::bridge::settings::load(&dir.join("bridge")).expect("the example loads");
    assert_eq!(settings.machine_name(), "laptop-b");
    assert!(settings.team().is_some(), "the example names a team service");
    let _ = std::fs::remove_dir_all(&dir);
    // A typo in the same example is refused, which is what makes the check worth having.
    let broken: PathBuf = std::env::temp_dir().join(format!("sesync-readme-settings-broken-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&broken);
    std::fs::create_dir_all(broken.join("bridge")).unwrap();
    std::fs::write(broken.join("bridge/settings.json"), block.replace("\"machine\"", "\"machin\"")).unwrap();
    assert!(sesync::bridge::settings::load(&broken.join("bridge")).is_err());
    let _ = std::fs::remove_dir_all(&broken);
}
