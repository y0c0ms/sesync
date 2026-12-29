//! What the viewer remembers between two starts: its key, whether the list is open, folded or away, and the open tabs.
//! `<config>/viewer.json`, written whole. A damaged or missing file is the defaults: nothing in it is worth a refusal.

use super::model::{Id, Side};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    /// The viewer's key, as `ViewerKey::parse` reads it. None is the default one.
    pub key: Option<String>,
    pub side: Side,
    /// The open tabs with their titles, and which one was in front.
    pub tabs: Vec<(Id, String)>,
    pub active: usize,
}

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join("viewer.json")
}

pub fn load(config_dir: &Path) -> Memory {
    let saved: Value = std::fs::read_to_string(path(config_dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or("").to_string();
    let tabs: Vec<(Id, String)> = saved["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| (Id { machine: text(t, "machine"), worktree: text(t, "worktree"), pane: text(t, "pane") }, text(t, "title")))
        .filter(|(id, _)| !id.machine.is_empty())
        .collect();
    Memory {
        key: saved["key"].as_str().map(str::to_string),
        side: match saved["list"].as_str() {
            Some("folded") => Side::Folded,
            Some("hidden") => Side::Hidden,
            _ => Side::Open,
        },
        active: saved["active"].as_u64().map_or(0, |n| (n as usize).min(tabs.len().saturating_sub(1))),
        tabs,
    }
}

pub fn save(config_dir: &Path, memory: &Memory) -> Result<(), String> {
    let list = match memory.side {
        Side::Open => "open",
        Side::Folded => "folded",
        Side::Hidden => "hidden",
    };
    let tabs: Vec<Value> = memory
        .tabs
        .iter()
        .map(|(id, title)| json!({ "machine": id.machine, "worktree": id.worktree, "pane": id.pane, "title": title }))
        .collect();
    let text = json!({ "key": memory.key, "list": list, "tabs": tabs, "active": memory.active }).to_string();
    crate::bridge::write_owner_only(&path(config_dir), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_chosen_is_there_at_the_next_start() {
        let dir = std::env::temp_dir().join(format!("sesync-view-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&dir), Memory::default(), "nothing saved yet");
        let id = Id { machine: "pc".into(), worktree: "w".into(), pane: "t1".into() };
        let memory = Memory { key: Some("ctrl-g".into()), side: Side::Folded, tabs: vec![(id, "Fix".into())], active: 0 };
        save(&dir, &memory).unwrap();
        assert_eq!(load(&dir), memory);
        save(&dir, &Memory { side: Side::Hidden, ..Memory::default() }).unwrap();
        assert_eq!(load(&dir).side, Side::Hidden);
        std::fs::write(path(&dir), "{ damaged").unwrap();
        assert_eq!(load(&dir), Memory::default());
        std::fs::write(path(&dir), r#"{"tabs":[{"machine":"pc"}],"active":9}"#).unwrap();
        assert_eq!(load(&dir).active, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
