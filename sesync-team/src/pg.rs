//! Postgres implementation of the service `Store`. It persists what the service decides and
//! holds no rules of its own. Spaces are stored as wrapped bytes (see `wrap`), records as
//! sealed bytes; gates and backup policies as their serialized form. Nothing is readable
//! from the database without the master key.

use crate::backup::BackupPolicy;
use crate::registry::{self, MachineRecord, MailRecord};
use crate::service::{JoinRequest, Store};
use crate::signed_records::HEAD_LEN;
use crate::spaces::Space;
use crate::totp::JoinGate;
use postgres::{Client, NoTls};
use std::cell::{Cell, RefCell};
use std::time::Duration;

pub struct PgStore {
    client: RefCell<Client>,
    url: String,
    master: [u8; 32],
    /// A request's transaction is open (`Store::begin`).
    in_transaction: Cell<bool>,
    /// A statement failed since the last `begin`.
    failed: Cell<bool>,
    /// Between `begin` and `finish`.
    in_request: Cell<bool>,
}

impl PgStore {
    pub fn connect(url: &str, master: [u8; 32]) -> Result<PgStore, String> {
        let client = open(url).map_err(|e| e.to_string())?;
        Ok(PgStore { client: RefCell::new(client), url: url.to_string(), master,
            in_transaction: Cell::new(false), failed: Cell::new(false), in_request: Cell::new(false) })
    }

    /// Connect, retrying with a growing wait. A pod that connects in its first seconds can
    /// be refused while the network policy is still being programmed (kube-router race), so a
    /// single attempt at startup is not enough. Gives up after `attempts` tries.
    pub fn connect_with_retry(url: &str, master: [u8; 32], attempts: u32, wait: std::time::Duration)
        -> Result<PgStore, String>
    {
        let mut last = String::from("no attempt made");
        for n in 0..attempts.max(1) {
            match PgStore::connect(url, master) {
                Ok(store) => return Ok(store),
                Err(e) => {
                    last = e;
                    if n + 1 < attempts {
                        std::thread::sleep(wait * (n + 1));
                    }
                }
            }
        }
        Err(last)
    }

    /// Make sure the connection is alive, reconnecting if it was dropped (for example when the
    /// database restarted). A failed reconnect leaves the old client in place, so the next call
    /// tries again rather than panicking. Never inside a request's transaction: a new connection
    /// would run the rest of the request outside it.
    fn ensure_connected(&self) {
        if self.in_transaction.get() {
            return;
        }
        let alive = self.client.borrow_mut().simple_query("SELECT 1").is_ok();
        if !alive {
            if let Ok(fresh) = open(&self.url) {
                *self.client.borrow_mut() = fresh;
            }
        }
    }

    /// The running request has already failed: nothing more of it runs. Its `BEGIN` may be what failed, and a later
    /// statement on a new connection would then be kept on its own, though the request is answered "unavailable".
    fn abandoned(&self) -> bool {
        self.in_request.get() && self.failed.get()
    }

    /// The schema version this binary understands. A database recorded above it is refused: an
    /// older binary must never read a schema it cannot know.
    pub const SCHEMA_VERSION: i32 = 4;

    /// Apply every pending migration step, in order, each in its own transaction, recording it in
    /// `schema_migrations`. Idempotent: a step already recorded is skipped. A database created
    /// before the version table is adopted by step 1, whose tables are all `CREATE … IF NOT
    /// EXISTS`. Safe on every start, and safe to run on a live database.
    ///
    /// Refuses to run on a schema newer than this binary knows: the worst upgrade mistake (an old
    /// binary against a new database) becomes a clear refusal instead of silent corruption.
    pub fn migrate(&self) -> Result<(), String> {
        self.client.borrow_mut().batch_execute(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version INTEGER PRIMARY KEY,
                 applied_at BIGINT NOT NULL,
                 name TEXT NOT NULL);",
        ).map_err(db_error)?;
        let current = self.schema_version().unwrap_or(0);
        if current > Self::SCHEMA_VERSION {
            return Err(format!(
                "database schema {current} is newer than this binary supports ({})", Self::SCHEMA_VERSION));
        }
        for (version, name, sql) in MIGRATIONS {
            if *version <= current {
                continue;
            }
            let mut client = self.client.borrow_mut();
            let mut tx = client.transaction().map_err(db_error)?;
            tx.batch_execute(sql).map_err(db_error)?;
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at, name) VALUES ($1, $2, $3)
                 ON CONFLICT (version) DO NOTHING",
                &[version, &at, name],
            ).map_err(db_error)?;
            tx.commit().map_err(db_error)?;
        }
        Ok(())
    }

    /// The highest schema version recorded, or None on a database that never migrated.
    pub fn schema_version(&self) -> Option<i32> {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_opt("SELECT MAX(version) FROM schema_migrations", &[])
            .ok().flatten()
            .and_then(|row| row.get::<_, Option<i32>>(0))
    }

    /// Drop every table and create the current schema. For tests only.
    pub fn reset(&self) -> Result<(), String> {
        self.client.borrow_mut().batch_execute(
            "DROP TABLE IF EXISTS records, spaces, gates, backups, owners, enrolled, trust, admin_keys,
                 devices, requests, tombstones, machines, summaries, mail, sr2_closed, schema_migrations;",
        ).map_err(db_error)?;
        self.migrate()
    }

    /// Remember and log a database error, and pass a success through. Every statement goes through here, so no
    /// error is dropped: the request it belongs to is answered "unavailable" (`Service::transact`).
    fn noted<T>(&self, result: Result<T, postgres::Error>) -> Option<T> {
        result.map_err(|e| self.failure(&db_error(e))).ok()
    }

    /// Mark the running request as failed. The reason is the database's code and message, never a value.
    fn failure(&self, why: &str) {
        self.failed.set(true);
        eprintln!("level=error event=database_error reason={why:?}");
    }

    fn row(&self, sql: &str, params: &[&(dyn postgres::types::ToSql + Sync)]) -> Option<postgres::Row> {
        if self.abandoned() {
            return None;
        }
        self.ensure_connected();
        let row = self.client.borrow_mut().query_opt(sql, params);
        self.noted(row).flatten()
    }

    fn rows(&self, sql: &str, params: &[&(dyn postgres::types::ToSql + Sync)]) -> Vec<postgres::Row> {
        if self.abandoned() {
            return Vec::new();
        }
        self.ensure_connected();
        let rows = self.client.borrow_mut().query(sql, params);
        self.noted(rows).unwrap_or_default()
    }

    /// The first column of the row a query finds.
    fn bytes(&self, sql: &str, params: &[&(dyn postgres::types::ToSql + Sync)]) -> Option<Vec<u8>> {
        self.row(sql, params).map(|r| r.get(0))
    }

    /// Run a write; returns how many rows it touched.
    fn write(&self, sql: &str, params: &[&(dyn postgres::types::ToSql + Sync)]) -> u64 {
        if self.abandoned() {
            return 0;
        }
        self.ensure_connected();
        let done = self.client.borrow_mut().execute(sql, params);
        self.noted(done).unwrap_or(0)
    }
}

/// A connection that gives up: on a host that went away (the connect and unacknowledged-data limits) and on a
/// statement that does not finish. Every request waits on the one connection. A limit the URL sets is kept.
fn open(url: &str) -> Result<Client, postgres::Error> {
    let mut config: postgres::Config = url.parse()?;
    if config.get_connect_timeout().is_none() {
        config.connect_timeout(Duration::from_secs(10));
    }
    if config.get_tcp_user_timeout().is_none() {
        config.tcp_user_timeout(Duration::from_secs(20));
    }
    let options = config.get_options().unwrap_or_default().to_string();
    if !options.contains("statement_timeout") {
        config.options(&format!("-c statement_timeout={STATEMENT_TIMEOUT_MS} {options}"));
    }
    config.connect(NoTls)
}

const STATEMENT_TIMEOUT_MS: u32 = 20_000;

/// The migration steps, in order. Each is applied once, in its own transaction. Additive only:
/// a step may add a table, an index or a nullable column with a default, never drop or rename.
const MIGRATIONS: &[(i32, &str, &str)] = &[
    // 1: the schema as it existed before the version table. Every statement is idempotent, so a
    // database created earlier is adopted without a rewrite.
    (1, "baseline",
     "CREATE TABLE IF NOT EXISTS spaces (name TEXT PRIMARY KEY, wrapped BYTEA NOT NULL);
      CREATE TABLE IF NOT EXISTS records (space TEXT NOT NULL, conversation TEXT NOT NULL,
          sealed BYTEA NOT NULL, PRIMARY KEY (space, conversation));
      CREATE TABLE IF NOT EXISTS gates (space TEXT NOT NULL, machine TEXT NOT NULL, state BYTEA NOT NULL,
          PRIMARY KEY (space, machine));
      CREATE TABLE IF NOT EXISTS backups (space TEXT PRIMARY KEY, policy TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS owners (space TEXT NOT NULL, machine TEXT NOT NULL, member TEXT NOT NULL,
          PRIMARY KEY (space, machine));
      CREATE TABLE IF NOT EXISTS enrolled (space TEXT NOT NULL, machine TEXT NOT NULL, at BIGINT NOT NULL,
          PRIMARY KEY (space, machine));
      CREATE TABLE IF NOT EXISTS trust (space TEXT PRIMARY KEY, signed_list BYTEA NOT NULL);
      CREATE TABLE IF NOT EXISTS admin_keys (space TEXT PRIMARY KEY, admin BYTEA NOT NULL);
      CREATE TABLE IF NOT EXISTS devices (space TEXT NOT NULL, machine TEXT NOT NULL, entry BYTEA NOT NULL,
          PRIMARY KEY (space, machine));
      CREATE TABLE IF NOT EXISTS requests (space TEXT NOT NULL, machine TEXT NOT NULL, member TEXT NOT NULL,
          entry BYTEA NOT NULL, requested_at BIGINT NOT NULL, PRIMARY KEY (space, machine));
      CREATE TABLE IF NOT EXISTS tombstones (space TEXT NOT NULL, entry BYTEA NOT NULL,
          PRIMARY KEY (space, entry));"),
    // 2: the machine registry and the sealed session summary.
    (2, "machines",
     "CREATE TABLE IF NOT EXISTS machines (
          space TEXT NOT NULL,
          machine TEXT NOT NULL,
          name TEXT NOT NULL,
          reach TEXT NOT NULL,
          reach_source TEXT NOT NULL,
          platform TEXT NOT NULL DEFAULT '',
          capabilities TEXT NOT NULL DEFAULT '',
          direct_endpoint TEXT NOT NULL DEFAULT '',
          box_pub BYTEA NOT NULL,
          inbound_at BIGINT NOT NULL DEFAULT 0,
          last_seen BIGINT NOT NULL DEFAULT 0,
          revision BIGINT NOT NULL DEFAULT 0,
          created BIGINT NOT NULL,
          updated BIGINT NOT NULL,
          PRIMARY KEY (space, machine));
      CREATE TABLE IF NOT EXISTS summaries (
          space TEXT NOT NULL,
          machine TEXT NOT NULL,
          version BIGINT NOT NULL,
          sealed BYTEA NOT NULL,
          updated BIGINT NOT NULL,
          PRIMARY KEY (space, machine));"),
    // 3: the mailbox. Machines gain their mailbox key and the mail sequence; the queue holds one row per
    // envelope, unique per (space, machine, client_id) so a retried put is one row.
    (3, "mailbox",
     "ALTER TABLE machines ADD COLUMN IF NOT EXISTS kem_pub BYTEA NOT NULL DEFAULT '';
      ALTER TABLE machines ADD COLUMN IF NOT EXISTS kem_sig BYTEA NOT NULL DEFAULT '';
      ALTER TABLE machines ADD COLUMN IF NOT EXISTS mail_seq BIGINT NOT NULL DEFAULT 0;
      CREATE TABLE IF NOT EXISTS mail (
          space TEXT NOT NULL,
          machine TEXT NOT NULL,
          seq BIGINT NOT NULL,
          client_id TEXT NOT NULL,
          sender TEXT NOT NULL,
          envelope BYTEA NOT NULL,
          created BIGINT NOT NULL,
          expires BIGINT NOT NULL,
          delivered BOOLEAN NOT NULL DEFAULT FALSE,
          PRIMARY KEY (space, machine, seq),
          UNIQUE (space, machine, client_id));
      CREATE INDEX IF NOT EXISTS mail_sender ON mail (space, sender);"),
    // 4: the per-team SR2 close. A row is a team that no longer accepts SR2 records.
    (4, "sr2 closed",
     "CREATE TABLE IF NOT EXISTS sr2_closed (space TEXT PRIMARY KEY);"),
];

fn db_error(e: postgres::Error) -> String {
    match e.as_db_error() {
        Some(db) => format!("{}: {}", db.code().code(), db.message()),
        None => e.to_string(),
    }
}

impl Store for PgStore {
    fn begin(&mut self) {
        // A request that panicked can have left its transaction open.
        if self.in_transaction.replace(false) {
            let _ = self.client.borrow_mut().batch_execute("ROLLBACK");
        }
        self.failed.set(false);
        self.in_request.set(true);
        self.ensure_connected();
        let begun = self.client.borrow_mut().batch_execute("BEGIN");
        self.in_transaction.set(self.noted(begun).is_some());
    }

    fn finish(&mut self) -> bool {
        self.in_request.set(false);
        if self.in_transaction.replace(false) {
            if !self.failed.get() {
                let committed = self.client.borrow_mut().batch_execute("COMMIT");
                self.noted(committed);
            } else {
                let _ = self.client.borrow_mut().batch_execute("ROLLBACK");
            }
        }
        !self.failed.get()
    }

    fn failed(&self) -> bool { self.failed.get() }

    /// A space whose stored bytes do not unwrap (another master key) is a failure, not a missing space: a caller
    /// told "missing" would create it again over the old one.
    fn load_space(&self, name: &str) -> Option<Space> {
        let wrapped = self.bytes("SELECT wrapped FROM spaces WHERE name = $1", &[&name])?;
        let space = crate::wrap::unwrap_space(&wrapped, &self.master).ok();
        if space.is_none() {
            self.failure("a stored space does not unwrap with this master key");
        }
        space
    }

    /// A read error counts as closed: the safe answer for SR2 is refusal.
    fn sr2_closed(&self, space: &str) -> bool {
        self.row("SELECT space FROM sr2_closed WHERE space = $1", &[&space]).is_some() || self.failed.get()
    }

    fn close_sr2(&mut self, space: &str) {
        self.write("INSERT INTO sr2_closed (space) VALUES ($1) ON CONFLICT (space) DO NOTHING", &[&space]);
    }

    fn save_space(&mut self, space: Space) {
        match crate::wrap::wrap_space(&space, &self.master) {
            Ok(wrapped) => {
                self.write("INSERT INTO spaces (name, wrapped) VALUES ($1, $2)
                     ON CONFLICT (name) DO UPDATE SET wrapped = EXCLUDED.wrapped", &[&space.name, &wrapped]);
            }
            Err(_) => self.failure("a space could not be wrapped"),
        }
    }

    fn record(&self, space: &str, conv: &str) -> Option<Vec<u8>> {
        self.bytes("SELECT sealed FROM records WHERE space = $1 AND conversation = $2", &[&space, &conv])
    }

    fn record_head(&self, space: &str, conv: &str) -> Option<Vec<u8>> {
        self.bytes("SELECT substring(sealed FROM 1 FOR $3) FROM records WHERE space = $1 AND conversation = $2",
            &[&space, &conv, &(HEAD_LEN as i32)])
    }

    fn record_heads(&self, space: &str) -> Vec<(String, Vec<u8>)> {
        self.rows("SELECT conversation, substring(sealed FROM 1 FOR $2) FROM records WHERE space = $1 ORDER BY conversation",
            &[&space, &(HEAD_LEN as i32)])
            .iter().map(|r| (r.get(0), r.get(1))).collect()
    }

    fn save_trust_list(&mut self, space: &str, bytes: Vec<u8>) {
        self.write("INSERT INTO trust (space, signed_list) VALUES ($1, $2)
             ON CONFLICT (space) DO UPDATE SET signed_list = EXCLUDED.signed_list", &[&space, &bytes]);
    }

    fn load_trust_list(&self, space: &str) -> Option<Vec<u8>> {
        self.bytes("SELECT signed_list FROM trust WHERE space = $1", &[&space])
    }

    fn save_admin_key(&mut self, space: &str, key: Vec<u8>) {
        // Pinned once: a later attempt to change the admin key is ignored.
        self.write("INSERT INTO admin_keys (space, admin) VALUES ($1, $2) ON CONFLICT (space) DO NOTHING", &[&space, &key]);
    }

    fn load_admin_key(&self, space: &str) -> Option<Vec<u8>> {
        self.bytes("SELECT admin FROM admin_keys WHERE space = $1", &[&space])
    }

    fn ping(&self) -> bool {
        if self.abandoned() {
            return false;
        }
        self.ensure_connected();
        self.client.borrow_mut().simple_query("SELECT 1").is_ok()
    }

    fn list_conversations(&self, space: &str) -> Vec<String> {
        self.rows("SELECT conversation FROM records WHERE space = $1 ORDER BY conversation", &[&space])
            .iter().map(|r| r.get(0)).collect()
    }

    fn put_record(&mut self, space: &str, conv: &str, sealed: Vec<u8>) {
        self.write("INSERT INTO records (space, conversation, sealed) VALUES ($1, $2, $3)
             ON CONFLICT (space, conversation) DO UPDATE SET sealed = EXCLUDED.sealed", &[&space, &conv, &sealed]);
    }

    fn load_gate(&self, space: &str, machine: &str) -> Option<JoinGate> {
        let state = self.bytes("SELECT state FROM gates WHERE space = $1 AND machine = $2", &[&space, &machine])?;
        JoinGate::from_bytes(&state, &self.master)
    }

    fn save_gate(&mut self, space: &str, machine: &str, gate: JoinGate) {
        let state = gate.to_bytes(&self.master);
        self.write("INSERT INTO gates (space, machine, state) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET state = EXCLUDED.state", &[&space, &machine, &state]);
    }

    fn load_backup(&self, space: &str) -> Option<BackupPolicy> {
        let row = self.row("SELECT policy FROM backups WHERE space = $1", &[&space])?;
        serde_json::from_str(&row.get::<_, String>(0)).ok()
    }

    fn save_backup(&mut self, space: &str, policy: BackupPolicy) {
        let text = serde_json::to_string(&policy).unwrap_or_default();
        self.write("INSERT INTO backups (space, policy) VALUES ($1, $2)
             ON CONFLICT (space) DO UPDATE SET policy = EXCLUDED.policy", &[&space, &text]);
    }

    fn load_owner(&self, space: &str, machine: &str) -> Option<String> {
        self.row("SELECT member FROM owners WHERE space = $1 AND machine = $2", &[&space, &machine]).map(|r| r.get(0))
    }

    fn load_enrolled_at(&self, space: &str, machine: &str) -> Option<u64> {
        self.row("SELECT at FROM enrolled WHERE space = $1 AND machine = $2", &[&space, &machine])
            .map(|r| r.get::<_, i64>(0) as u64)
    }

    fn save_enrolled_at(&mut self, space: &str, machine: &str, at: u64) {
        // Every code-confirmed enrolment starts a new renewal window; renewals never call this.
        self.write("INSERT INTO enrolled (space, machine, at) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET at = EXCLUDED.at", &[&space, &machine, &(at as i64)]);
    }

    fn save_owner(&mut self, space: &str, machine: &str, member: &str) {
        self.write("INSERT INTO owners (space, machine, member) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET member = EXCLUDED.member", &[&space, &machine, &member]);
    }

    fn load_device(&self, space: &str, machine: &str) -> Option<Vec<u8>> {
        self.bytes("SELECT entry FROM devices WHERE space = $1 AND machine = $2", &[&space, &machine])
    }

    fn save_device(&mut self, space: &str, machine: &str, entry: Vec<u8>) {
        self.write("INSERT INTO devices (space, machine, entry) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET entry = EXCLUDED.entry", &[&space, &machine, &entry]);
    }

    fn devices(&self, space: &str) -> Vec<(String, Vec<u8>)> {
        self.rows("SELECT machine, entry FROM devices WHERE space = $1 ORDER BY machine", &[&space])
            .iter().map(|r| (r.get(0), r.get(1))).collect()
    }

    fn remove_device(&mut self, space: &str, machine: &str) {
        self.write("DELETE FROM devices WHERE space = $1 AND machine = $2", &[&space, &machine]);
    }

    fn requests(&self, space: &str) -> Vec<JoinRequest> {
        self.rows("SELECT member, machine, entry, requested_at FROM requests WHERE space = $1 ORDER BY machine", &[&space])
            .iter().map(|r| JoinRequest {
                member: r.get(0),
                machine: r.get(1),
                entry: r.get(2),
                requested_at: r.get::<_, i64>(3) as u64,
            }).collect()
    }

    fn save_request(&mut self, space: &str, request: &JoinRequest) {
        self.write("INSERT INTO requests (space, machine, member, entry, requested_at) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (space, machine) DO UPDATE SET member = EXCLUDED.member, entry = EXCLUDED.entry,
                 requested_at = EXCLUDED.requested_at",
            &[&space, &request.machine, &request.member, &request.entry, &(request.requested_at as i64)]);
    }

    fn remove_request(&mut self, space: &str, machine: &str) {
        self.write("DELETE FROM requests WHERE space = $1 AND machine = $2", &[&space, &machine]);
    }

    /// A read error counts as revoked: the safe answer at the door is refusal.
    fn is_tombstoned(&self, space: &str, entry: &[u8]) -> bool {
        self.row("SELECT 1 FROM tombstones WHERE space = $1 AND substring(entry FROM 1 FOR 64) = $2 LIMIT 1",
            &[&space, &crate::membership::device_id(entry)]).is_some() || self.failed.get()
    }

    fn save_tombstone(&mut self, space: &str, entry: &[u8]) {
        self.write("INSERT INTO tombstones (space, entry) VALUES ($1, $2) ON CONFLICT (space, entry) DO NOTHING",
            &[&space, &entry]);
    }

    fn remove_tombstone(&mut self, space: &str, entry: &[u8]) {
        self.write("DELETE FROM tombstones WHERE space = $1 AND substring(entry FROM 1 FOR 64) = $2",
            &[&space, &crate::membership::device_id(entry)]);
    }

    fn load_token_key(&self, space: &str) -> Option<[u8; 32]> {
        self.load_space(space).and_then(|sp| sp.token_key())
    }

    fn load_machine(&self, space: &str, machine: &str) -> Option<MachineRecord> {
        self.row(&format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE space = $1 AND machine = $2"), &[&space, &machine])
            .map(|row| machine_from_row(&row))
    }

    fn save_machine(&mut self, m: &MachineRecord) {
        self.write("INSERT INTO machines (space, machine, name, reach, reach_source, platform, capabilities,
                 direct_endpoint, box_pub, kem_pub, kem_sig, inbound_at, last_seen, revision, created, updated)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
             ON CONFLICT (space, machine) DO UPDATE SET name = EXCLUDED.name, reach = EXCLUDED.reach,
                 reach_source = EXCLUDED.reach_source, platform = EXCLUDED.platform,
                 capabilities = EXCLUDED.capabilities, direct_endpoint = EXCLUDED.direct_endpoint,
                 box_pub = EXCLUDED.box_pub, kem_pub = EXCLUDED.kem_pub, kem_sig = EXCLUDED.kem_sig,
                 inbound_at = EXCLUDED.inbound_at, last_seen = EXCLUDED.last_seen,
                 revision = EXCLUDED.revision, updated = EXCLUDED.updated",
            &[&m.space, &m.machine, &m.name, &registry::reach_stored(m.reach),
              &registry::reach_source_stored(m.reach_source), &m.platform,
              &registry::join_capabilities(&m.capabilities), &m.direct_endpoint, &m.box_pub,
              &m.kem_pub, &m.kem_sig,
              &(m.inbound_at as i64), &(m.last_seen as i64), &(m.revision as i64),
              &(m.created as i64), &(m.updated as i64)]);
    }

    fn machines(&self, space: &str) -> Vec<MachineRecord> {
        self.rows(&format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE space = $1 ORDER BY machine"), &[&space])
            .iter().map(machine_from_row).collect()
    }

    fn remove_machine(&mut self, space: &str, machine: &str) {
        self.write("DELETE FROM machines WHERE space = $1 AND machine = $2", &[&space, &machine]);
        self.write("DELETE FROM summaries WHERE space = $1 AND machine = $2", &[&space, &machine]);
    }

    fn put_summary(&mut self, space: &str, machine: &str, version: u64, sealed: &[u8], updated: u64) {
        self.write("INSERT INTO summaries (space, machine, version, sealed, updated) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (space, machine) DO UPDATE SET version = EXCLUDED.version,
                 sealed = EXCLUDED.sealed, updated = EXCLUDED.updated",
            &[&space, &machine, &(version as i64), &sealed, &(updated as i64)]);
    }

    fn summary(&self, space: &str, machine: &str) -> Option<(u64, Vec<u8>)> {
        self.row("SELECT version, sealed FROM summaries WHERE space = $1 AND machine = $2", &[&space, &machine])
            .map(|row| (row.get::<_, i64>(0) as u64, row.get(1)))
    }

    fn next_mail_seq(&mut self, space: &str, machine: &str) -> u64 {
        let row = self.row(
            "UPDATE machines SET mail_seq = mail_seq + 1 WHERE space = $1 AND machine = $2 RETURNING mail_seq",
            &[&space, &machine]);
        if row.is_none() {
            self.failure("a mail sequence was asked for a machine with no row");
        }
        row.map_or(0, |row| row.get::<_, i64>(0) as u64)
    }

    fn save_mail(&mut self, mail: &MailRecord) {
        self.write("INSERT INTO mail (space, machine, seq, client_id, sender, envelope, created, expires, delivered)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (space, machine, seq) DO UPDATE SET client_id = EXCLUDED.client_id,
                 sender = EXCLUDED.sender, envelope = EXCLUDED.envelope, created = EXCLUDED.created,
                 expires = EXCLUDED.expires, delivered = EXCLUDED.delivered",
            &[&mail.space, &mail.machine, &(mail.seq as i64), &mail.client_id, &mail.sender, &mail.envelope,
              &(mail.created as i64), &(mail.expires as i64), &mail.delivered]);
    }

    fn mail_for(&self, space: &str, machine: &str) -> Vec<MailRecord> {
        self.rows("SELECT space, machine, seq, client_id, sender, envelope, created, expires, delivered
             FROM mail WHERE space = $1 AND machine = $2 ORDER BY seq", &[&space, &machine])
            .iter().map(|row| MailRecord {
                space: row.get(0),
                machine: row.get(1),
                seq: row.get::<_, i64>(2) as u64,
                client_id: row.get(3),
                sender: row.get(4),
                envelope: row.get(5),
                created: row.get::<_, i64>(6) as u64,
                expires: row.get::<_, i64>(7) as u64,
                delivered: row.get(8),
            }).collect()
    }

    fn remove_mail(&mut self, space: &str, machine: &str, seqs: &[u64]) -> usize {
        let seqs: Vec<i64> = seqs.iter().map(|s| *s as i64).collect();
        self.write("DELETE FROM mail WHERE space = $1 AND machine = $2 AND seq = ANY($3)", &[&space, &machine, &seqs]) as usize
    }

    fn mark_mail_delivered(&mut self, space: &str, machine: &str, seqs: &[u64]) {
        let seqs: Vec<i64> = seqs.iter().map(|s| *s as i64).collect();
        self.write("UPDATE mail SET delivered = TRUE WHERE space = $1 AND machine = $2 AND seq = ANY($3)",
            &[&space, &machine, &seqs]);
    }

    fn remove_mail_involving(&mut self, space: &str, machine: &str) {
        self.write("DELETE FROM mail WHERE space = $1 AND (machine = $2 OR sender = $2)", &[&space, &machine]);
    }
}

/// The `machines` columns every read names, in the order `machine_from_row` reads them.
const MACHINE_COLUMNS: &str = "space, machine, name, reach, reach_source, platform, capabilities, direct_endpoint,
    box_pub, kem_pub, kem_sig, inbound_at, last_seen, revision, created, updated";

/// One `machines` row. A stored value this build does not know falls back to the transport default,
/// never to a guess that would make a viewer dial a machine that is not dialable.
fn machine_from_row(row: &postgres::Row) -> MachineRecord {
    let reach: String = row.get("reach");
    let source: String = row.get("reach_source");
    MachineRecord {
        space: row.get("space"),
        machine: row.get("machine"),
        name: row.get("name"),
        reach: sesync_protocol::registry::Reach::parse(&reach).unwrap_or_default(),
        reach_source: sesync_protocol::registry::ReachSource::parse(&source).unwrap_or_default(),
        platform: row.get("platform"),
        capabilities: registry::split_capabilities(&row.get::<_, String>("capabilities")),
        direct_endpoint: row.get("direct_endpoint"),
        box_pub: row.get("box_pub"),
        kem_pub: row.get("kem_pub"),
        kem_sig: row.get("kem_sig"),
        inbound_at: row.get::<_, i64>("inbound_at") as u64,
        last_seen: row.get::<_, i64>("last_seen") as u64,
        revision: row.get::<_, i64>("revision") as u64,
        created: row.get::<_, i64>("created") as u64,
        updated: row.get::<_, i64>("updated") as u64,
    }
}
