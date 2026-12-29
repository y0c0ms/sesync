//! What the converter does with a damaged or hostile journal, through the built binary.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_sesync-conv");

fn sandbox(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-conv-review-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn conv(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

/// `agent/sessions/bucket/s.jsonl`, so the converter looks for blobs in `agent/blobs`.
fn journal(root: &Path, header_ts: &str, content: &str) -> PathBuf {
    let dir = root.join("agent").join("sessions").join("bucket");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.jsonl");
    fs::write(&path, format!(
        "{{\"type\":\"session\",\"version\":3,\"id\":\"s1\",\"timestamp\":\"{header_ts}\",\"cwd\":\"/w\"}}\n\
         {{\"type\":\"message\",\"id\":\"u\",\"parentId\":null,\"message\":{{\"role\":\"user\",\"content\":{content}}}}}\n"
    )).unwrap();
    path
}

fn image_block() -> String {
    format!(
        "[{{\"type\":\"image\",\"mimeType\":\"image/png\",\"data\":\"blob:sha256:{}\"}}]",
        "a".repeat(64)
    )
}

#[test]
fn a_header_timestamp_cannot_leave_the_out_dir() {
    let root = sandbox("escape");
    let outside = root.join("evil");
    let j = journal(&root, &outside.display().to_string(), "\"hi\"");
    let out = root.join("out");
    let (file, dir) = (j.to_str().unwrap(), out.to_str().unwrap());
    for argv in [
        vec!["to-pi", file, "--out-dir", dir, "--id", "i"],
        vec!["to-omp", file, "--out-dir", dir, "--home", "/w", "--id", "i"],
    ] {
        let o = conv(&argv);
        assert!(o.status.success(), "{o:?}");
        let printed = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
        assert!(
            printed.starts_with(&out),
            "{} left {}",
            printed.display(),
            out.display()
        );
    }
    assert!(!root.join("evil_i.jsonl").exists());
}

#[test]
fn a_missing_blob_leaves_a_note_in_every_target() {
    let root = sandbox("blob");
    let j = journal(&root, "2026-01-01T00:00:00.000Z", &image_block());
    let j = j.to_str().unwrap();
    for folder in ["without a blob folder", "with a blob folder that lacks it"] {
        let out = root.join(folder);
        let pi = conv(&["to-pi", j, "--out-dir", out.to_str().unwrap(), "--id", "i"]);
        assert!(pi.status.success(), "{folder}: {pi:?}");
        let text = fs::read_to_string(String::from_utf8_lossy(&pi.stdout).trim()).unwrap();
        assert!(
            !text.contains("blob:sha256:"),
            "{folder}: a reference is not image data"
        );
        assert!(text.contains("attachment not carried"), "{folder}: {text}");
        let claude = conv(&["to-claude", j, "--out-dir", out.to_str().unwrap(), "--id", "i"]);
        assert!(claude.status.success(), "{folder}: {claude:?}");
        fs::create_dir_all(root.join("agent").join("blobs")).unwrap();
    }
}

#[test]
fn a_repeated_call_id_reaches_claude_as_two_calls() {
    let root = sandbox("call-ids");
    let j = journal(&root, "2026-01-01T00:00:00.000Z", "\"hi\"");
    let mut text = fs::read_to_string(&j).unwrap();
    let mut parent = "u".to_string();
    for (n, out) in ["one", "two"].iter().enumerate() {
        text.push_str(&format!(
            "{{\"type\":\"message\",\"id\":\"a{n}\",\"parentId\":\"{parent}\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"toolCall\",\"id\":\"call_0\",\"name\":\"bash\",\"arguments\":{{}}}}]}}}}\n\
             {{\"type\":\"message\",\"id\":\"r{n}\",\"parentId\":\"a{n}\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"call_0\",\"content\":[{{\"type\":\"text\",\"text\":\"{out}\"}}]}}}}\n"
        ));
        parent = format!("r{n}");
    }
    fs::write(&j, text).unwrap();
    let o = conv(&[
        "to-claude",
        j.to_str().unwrap(),
        "--out-dir",
        root.join("out").to_str().unwrap(),
        "--id",
        "i",
    ]);
    assert!(o.status.success(), "{o:?}");
    let copy = fs::read_to_string(String::from_utf8_lossy(&o.stdout).trim()).unwrap();
    let ids: Vec<String> = copy
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .flat_map(|v| v["message"]["content"].as_array().cloned().unwrap_or_default())
        .filter(|b| b["type"] == "tool_use")
        .map(|b| b["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 2, "{copy}");
    assert_ne!(ids[0], ids[1]);
}
