//! `TEAM_REQUIRE_PG=1` promises that no database test is skipped. A test that reads the variable itself and returns
//! early breaks that promise silently, so the variable is read in `common` or beside a check of TEAM_REQUIRE_PG.

#[test]
fn no_database_test_can_skip_silently_where_a_database_is_required() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut silent: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "rs") || path.ends_with("pg_guard.rs") { continue; }
        let text = std::fs::read_to_string(&path).unwrap();
        if text.contains("var(\"TEAM_TEST_PG\")") && !text.contains("TEAM_REQUIRE_PG") {
            silent.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    assert!(silent.is_empty(), "these skip without a word: {silent:?}");
}
