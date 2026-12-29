//! Every HTTP call trusts what the operating system trusts, and goes through the proxy it names: a call built beside
//! `http_agent` uses the roots compiled into `ureq`, so a join behind a TLS-inspecting proxy fails and a root the platform
//! removed is still trusted with the team token.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_module_builds_an_http_agent_of_its_own() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(files.len() > 50, "the sources were found");
    let own: Vec<String> = files.iter()
        .filter(|p| !p.ends_with("http_agent.rs"))
        .flat_map(|p| {
            let text = std::fs::read_to_string(p).unwrap();
            let builds = ["AgentBuilder", "ureq::agent()", "ureq::get(", "ureq::post(", "ureq::request("];
            text.lines().enumerate()
                .filter(|(_, line)| builds.iter().any(|b| line.contains(b)))
                .map(|(n, _)| format!("{}:{}", p.strip_prefix(&src).unwrap().display(), n + 1))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(own.is_empty(), "use http_agent::agent or agent_for: {own:?}");
}
