//! The production schema step. It must create a fresh schema, be a no-op the second time, and
//! never touch existing data. Runs only against TEAM_TEST_PG, in its own schema.

use sesync_team::pg::PgStore;
use sesync_team::service::Service;

fn schema_url(url: &str, schema: &str) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}options=-c%20search_path%3D{schema}")
}

fn fresh_schema(url: &str, schema: &str) {
    let mut c = postgres::Client::connect(url, postgres::NoTls).unwrap();
    c.batch_execute(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};")).unwrap();
}

#[test]
fn migrate_creates_a_fresh_schema_and_is_idempotent() {
    let Some(url) = std::env::var("TEAM_TEST_PG").ok() else { return };
    fresh_schema(&url, "t_migrate_fresh");
    let store = PgStore::connect(&schema_url(&url, "t_migrate_fresh"), [4u8; 32]).unwrap();
    store.migrate().expect("first migrate creates the tables");
    store.migrate().expect("second migrate is a no-op");
    let mut s = Service::new(store);
    s.create_space("team-m", &["alice"]).expect("the schema accepts a space");
}

#[test]
fn migrate_never_drops_existing_data() {
    let Some(url) = std::env::var("TEAM_TEST_PG").ok() else { return };
    fresh_schema(&url, "t_migrate_keep");
    let store = PgStore::connect(&schema_url(&url, "t_migrate_keep"), [4u8; 32]).unwrap();
    store.migrate().unwrap();
    let mut s = Service::new(store);
    s.create_space("team-keep", &["alice"]).unwrap();
    // Run the production step again over the live data.
    let again = PgStore::connect(&schema_url(&url, "t_migrate_keep"), [4u8; 32]).unwrap();
    again.migrate().expect("migrate over existing data");
    // A fresh connection, so the check reads what is stored, not what this process holds.
    let reread = PgStore::connect(&schema_url(&url, "t_migrate_keep"), [4u8; 32]).unwrap();
    assert!(Service::new(reread).space_secret("team-keep").is_some(), "the space survives migrate");
}

/// The versioned runner records what it applied, so a restart is cheap and a rollback is refused.
#[test]
fn migrate_from_empty_creates_the_whole_schema() {
    let Some(url) = std::env::var("TEAM_TEST_PG").ok() else { return };
    fresh_schema(&url, "t_migrate_versioned");
    let store = PgStore::connect(&schema_url(&url, "t_migrate_versioned"), [7u8; 32]).unwrap();
    store.migrate().expect("migrate");
    assert_eq!(store.schema_version(), Some(PgStore::SCHEMA_VERSION));
    // The new tables exist and the service can write them.
    let mut s = Service::new(store);
    s.create_space("team-m", &["alice"]).unwrap();
    assert!(s.machine("team-m", "box-1").is_none(), "an empty registry reads, it does not fail");
}

#[test]
fn migrate_from_the_previous_version_is_idempotent() {
    let Some(url) = std::env::var("TEAM_TEST_PG").ok() else { return };
    fresh_schema(&url, "t_migrate_prev");
    let store_url = schema_url(&url, "t_migrate_prev");
    {
        let store = PgStore::connect(&store_url, [8u8; 32]).unwrap();
        store.migrate().unwrap();
    }
    {
        let mut s = Service::new(PgStore::connect(&store_url, [8u8; 32]).unwrap());
        s.create_space("team-prev", &["alice"]).unwrap();
    }
    // Put the database back at version 1: the registry and mail tables and their records are gone.
    let mut c = postgres::Client::connect(&store_url, postgres::NoTls).unwrap();
    c.batch_execute("DROP TABLE machines, summaries, mail; DELETE FROM schema_migrations WHERE version >= 2;").unwrap();
    let store = PgStore::connect(&store_url, [8u8; 32]).unwrap();
    assert_eq!(store.schema_version(), Some(1));
    store.migrate().expect("the pending step runs");
    assert_eq!(store.schema_version(), Some(PgStore::SCHEMA_VERSION));
    assert!(Service::new(store).space_secret("team-prev").is_some(), "no data was lost");
}

#[test]
fn migrate_refuses_a_newer_schema() {
    let Some(url) = std::env::var("TEAM_TEST_PG").ok() else { return };
    fresh_schema(&url, "t_migrate_newer");
    let store_url = schema_url(&url, "t_migrate_newer");
    let store = PgStore::connect(&store_url, [9u8; 32]).unwrap();
    store.migrate().unwrap();
    let mut c = postgres::Client::connect(&store_url, postgres::NoTls).unwrap();
    c.execute("INSERT INTO schema_migrations (version, applied_at, name) VALUES (99, 0, 'from-the-future')", &[]).unwrap();
    let err = store.migrate().unwrap_err();
    assert!(err.contains("newer") && err.contains("99"), "the refusal names both versions: {err}");
}
