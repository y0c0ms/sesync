//! One forwarding store for every test that needs a store to misbehave on purpose. It wraps
//! `MemoryStore`, forwards every call, and adds fault switches. When the `Store` trait grows a
//! method, only this file needs the new forwarding line; the test files do not.
#![allow(dead_code)]

use sesync_team::backup::BackupPolicy;
use sesync_team::registry::MachineRecord;
use sesync_team::service::{JoinRequest, MemoryStore, Store};
use sesync_team::spaces::Space;
use sesync_team::totp::JoinGate;
use std::cell::Cell;
use std::rc::Rc;

/// The fault switches. Cheap to clone; the clones share the same switches.
#[derive(Clone, Default)]
pub struct Faults {
    /// The database is unreachable: every read fails, every write is dropped, `ping` says false.
    pub database_down: Rc<Cell<bool>>,
    /// The database answers and reads, and every write fails: a full disk, a read-only standby.
    pub writes_fail: Rc<Cell<bool>>,
    /// Every read fails while `ping` still answers: a connection lost between two statements.
    pub reads_fail: Rc<Cell<bool>>,
    /// Reading the member list fails, and nothing else.
    pub list_read_fails: Rc<Cell<bool>>,
    /// With `reads_fail`: the space itself still reads.
    pub space_reads_work: Rc<Cell<bool>>,
    /// How many records were read in full.
    pub records_read: Rc<Cell<usize>>,
    /// A read or write failed since `begin`.
    failed: Rc<Cell<bool>>,
}

impl Faults {
    pub fn down(&self) -> bool {
        self.database_down.get()
    }

    /// Whether a read fails now; remembered as the request's failure.
    fn read_fails(&self) -> bool {
        let fails = self.down() || self.reads_fail.get();
        if fails { self.failed.set(true); }
        fails
    }

    /// Whether a write fails now; remembered as the request's failure.
    fn write_fails(&self) -> bool {
        let fails = self.down() || self.writes_fail.get();
        if fails { self.failed.set(true); }
        fails
    }
}

pub struct TestStore {
    inner: MemoryStore,
    faults: Faults,
}

impl TestStore {
    pub fn new() -> Self {
        Self { inner: MemoryStore::default(), faults: Faults::default() }
    }

    pub fn with_faults(faults: Faults) -> Self {
        Self { inner: MemoryStore::default(), faults }
    }

    /// A store whose database is unreachable from the start.
    pub fn database_down() -> Self {
        let store = Self::new();
        store.faults.database_down.set(true);
        store
    }

    fn down(&self) -> bool {
        self.faults.down()
    }
}

impl Default for TestStore {
    fn default() -> Self {
        Self::new()
    }
}

impl Store for TestStore {
    fn begin(&mut self) {
        self.faults.failed.set(false);
        self.inner.begin();
    }
    /// Only reports the failure; what a real database takes back is tested over Postgres (`store_failures.rs`).
    fn finish(&mut self) -> bool {
        self.inner.finish() && !self.faults.failed.get()
    }
    fn failed(&self) -> bool {
        self.faults.failed.get()
    }
    fn record_head(&self, space: &str, conv: &str) -> Option<Vec<u8>> {
        if self.faults.read_fails() { None } else { self.inner.record_head(space, conv) }
    }
    fn record_heads(&self, space: &str) -> Vec<(String, Vec<u8>)> {
        if self.faults.read_fails() { vec![] } else { self.inner.record_heads(space) }
    }
    fn sr2_closed(&self, space: &str) -> bool {
        if self.faults.read_fails() { true } else { self.inner.sr2_closed(space) }
    }
    fn close_sr2(&mut self, space: &str) {
        if !self.faults.write_fails() { self.inner.close_sr2(space) }
    }
    fn next_mail_seq(&mut self, space: &str, machine: &str) -> u64 {
        if self.faults.write_fails() { 0 } else { self.inner.next_mail_seq(space, machine) }
    }
    fn save_mail(&mut self, mail: &sesync_team::registry::MailRecord) {
        if !self.faults.write_fails() { self.inner.save_mail(mail) }
    }
    fn mail_for(&self, space: &str, machine: &str) -> Vec<sesync_team::registry::MailRecord> {
        if self.faults.read_fails() { vec![] } else { self.inner.mail_for(space, machine) }
    }
    fn remove_mail(&mut self, space: &str, machine: &str, seqs: &[u64]) -> usize {
        if self.faults.write_fails() { 0 } else { self.inner.remove_mail(space, machine, seqs) }
    }
    fn mark_mail_delivered(&mut self, space: &str, machine: &str, seqs: &[u64]) {
        if !self.faults.write_fails() { self.inner.mark_mail_delivered(space, machine, seqs) }
    }
    fn remove_mail_involving(&mut self, space: &str, machine: &str) {
        if !self.faults.write_fails() { self.inner.remove_mail_involving(space, machine) }
    }
    fn load_space(&self, name: &str) -> Option<Space> {
        if self.faults.space_reads_work.get() { return self.inner.load_space(name); }
        if self.faults.read_fails() { None } else { self.inner.load_space(name) }
    }
    fn save_space(&mut self, space: Space) {
        if !self.faults.write_fails() { self.inner.save_space(space) }
    }
    fn record(&self, space: &str, conv: &str) -> Option<Vec<u8>> {
        if self.faults.read_fails() { return None; }
        self.faults.records_read.set(self.faults.records_read.get() + 1);
        self.inner.record(space, conv)
    }
    fn put_record(&mut self, space: &str, conv: &str, sealed: Vec<u8>) {
        if !self.faults.write_fails() { self.inner.put_record(space, conv, sealed) }
    }
    fn list_conversations(&self, space: &str) -> Vec<String> {
        if self.faults.read_fails() { vec![] } else { self.inner.list_conversations(space) }
    }
    fn ping(&self) -> bool {
        !self.down()
    }
    fn save_trust_list(&mut self, space: &str, bytes: Vec<u8>) {
        if !self.faults.write_fails() { self.inner.save_trust_list(space, bytes) }
    }
    fn load_trust_list(&self, space: &str) -> Option<Vec<u8>> {
        if self.faults.list_read_fails.get() { self.faults.failed.set(true); return None; }
        if self.faults.read_fails() { None } else { self.inner.load_trust_list(space) }
    }
    fn save_admin_key(&mut self, space: &str, key: Vec<u8>) {
        if !self.faults.write_fails() { self.inner.save_admin_key(space, key) }
    }
    fn load_admin_key(&self, space: &str) -> Option<Vec<u8>> {
        if self.faults.read_fails() { None } else { self.inner.load_admin_key(space) }
    }
    fn load_gate(&self, space: &str, machine: &str) -> Option<JoinGate> {
        if self.faults.read_fails() { None } else { self.inner.load_gate(space, machine) }
    }
    fn save_gate(&mut self, space: &str, machine: &str, gate: JoinGate) {
        if !self.faults.write_fails() { self.inner.save_gate(space, machine, gate) }
    }
    fn load_backup(&self, space: &str) -> Option<BackupPolicy> {
        if self.faults.read_fails() { None } else { self.inner.load_backup(space) }
    }
    fn save_backup(&mut self, space: &str, policy: BackupPolicy) {
        if !self.faults.write_fails() { self.inner.save_backup(space, policy) }
    }
    fn load_token_key(&self, space: &str) -> Option<[u8; 32]> {
        if self.faults.read_fails() { None } else { self.inner.load_token_key(space) }
    }
    fn load_owner(&self, space: &str, machine: &str) -> Option<String> {
        if self.faults.read_fails() { None } else { self.inner.load_owner(space, machine) }
    }
    fn save_owner(&mut self, space: &str, machine: &str, member: &str) {
        if !self.faults.write_fails() { self.inner.save_owner(space, machine, member) }
    }
    fn load_enrolled_at(&self, space: &str, machine: &str) -> Option<u64> {
        if self.faults.read_fails() { None } else { self.inner.load_enrolled_at(space, machine) }
    }
    fn save_enrolled_at(&mut self, space: &str, machine: &str, at: u64) {
        if !self.faults.write_fails() { self.inner.save_enrolled_at(space, machine, at) }
    }
    fn load_device(&self, space: &str, machine: &str) -> Option<Vec<u8>> {
        if self.faults.read_fails() { None } else { self.inner.load_device(space, machine) }
    }
    fn save_device(&mut self, space: &str, machine: &str, entry: Vec<u8>) {
        if !self.faults.write_fails() { self.inner.save_device(space, machine, entry) }
    }
    fn devices(&self, space: &str) -> Vec<(String, Vec<u8>)> {
        if self.faults.read_fails() { Vec::new() } else { self.inner.devices(space) }
    }
    fn remove_device(&mut self, space: &str, machine: &str) {
        if !self.faults.write_fails() { self.inner.remove_device(space, machine) }
    }
    fn requests(&self, space: &str) -> Vec<JoinRequest> {
        if self.faults.read_fails() { Vec::new() } else { self.inner.requests(space) }
    }
    fn save_request(&mut self, space: &str, request: &JoinRequest) {
        if !self.faults.write_fails() { self.inner.save_request(space, request) }
    }
    fn remove_request(&mut self, space: &str, machine: &str) {
        if !self.faults.write_fails() { self.inner.remove_request(space, machine) }
    }
    fn is_tombstoned(&self, space: &str, entry: &[u8]) -> bool {
        self.faults.read_fails() || self.inner.is_tombstoned(space, entry)
    }
    fn save_tombstone(&mut self, space: &str, entry: &[u8]) {
        if !self.faults.write_fails() { self.inner.save_tombstone(space, entry) }
    }
    fn remove_tombstone(&mut self, space: &str, entry: &[u8]) {
        if !self.faults.write_fails() { self.inner.remove_tombstone(space, entry) }
    }
    fn load_machine(&self, space: &str, machine: &str) -> Option<MachineRecord> {
        if self.faults.read_fails() { None } else { self.inner.load_machine(space, machine) }
    }
    fn save_machine(&mut self, machine: &MachineRecord) {
        if !self.faults.write_fails() { self.inner.save_machine(machine) }
    }
    fn machines(&self, space: &str) -> Vec<MachineRecord> {
        if self.faults.read_fails() { Vec::new() } else { self.inner.machines(space) }
    }
    fn remove_machine(&mut self, space: &str, machine: &str) {
        if !self.faults.write_fails() { self.inner.remove_machine(space, machine) }
    }
    fn put_summary(&mut self, space: &str, machine: &str, version: u64, sealed: &[u8], updated: u64) {
        if !self.faults.write_fails() { self.inner.put_summary(space, machine, version, sealed, updated) }
    }
    fn summary(&self, space: &str, machine: &str) -> Option<(u64, Vec<u8>)> {
        if self.faults.read_fails() { None } else { self.inner.summary(space, machine) }
    }
}

/// Shared guard for tests that need a real database and the real server binary. Returns the
/// database URL and the binary path. Without them the test skips politely, unless the run is CI
/// (`TEAM_REQUIRE_PG`), where a skip must fail instead of quietly shrinking the suite.
pub fn live_env() -> Option<(String, String)> {
    match (std::env::var("TEAM_TEST_PG"), std::env::var("TEAM_SERVER_BIN")) {
        (Ok(pg), Ok(bin)) => Some((pg, bin)),
        _ => {
            if std::env::var("TEAM_REQUIRE_PG").is_ok() {
                panic!("TEAM_REQUIRE_PG is set but this test needs TEAM_TEST_PG and TEAM_SERVER_BIN");
            }
            eprintln!("skipped: set TEAM_TEST_PG and TEAM_SERVER_BIN");
            None
        }
    }
}

/// The database URL of a test that needs Postgres alone. A test without one skips politely, unless the run is CI
/// (`TEAM_REQUIRE_PG`), where a skip must fail.
pub fn pg_url() -> Option<String> {
    match std::env::var("TEAM_TEST_PG") {
        Ok(url) => Some(url),
        Err(_) => {
            assert!(std::env::var("TEAM_REQUIRE_PG").is_err(), "TEAM_REQUIRE_PG is set but this test needs TEAM_TEST_PG");
            eprintln!("skipped: set TEAM_TEST_PG to a throwaway Postgres URL");
            None
        }
    }
}

/// The URL of an empty schema of its own for one test.
pub fn fresh_schema(url: &str, schema: &str) -> String {
    let mut c = postgres::Client::connect(url, postgres::NoTls).expect("connect for schema setup");
    c.batch_execute(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};")).expect("create test schema");
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}options=-c%20search_path%3D{schema}")
}
