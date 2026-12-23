//! Postgres implementation of the service `Store`. It persists what the service decides and
//! holds no rules of its own. Spaces are stored as wrapped bytes (see `wrap`), records as
//! sealed bytes; gates and backup policies as their serialized form. Nothing is readable
//! from the database without the master key.

use crate::backup::BackupPolicy;
use crate::registry::{self, MachineRecord, MailRecord};
use crate::service::{JoinRequest, Store};
use crate::spaces::Space;
use crate::totp::JoinGate;
use postgres::{Client, NoTls};
use std::cell::RefCell;

pub struct PgStore {
    client: RefCell<Client>,
    url: String,
    master: [u8; 32],
}

impl PgStore {
    pub fn connect(url: &str, master: [u8; 32]) -> Result<PgStore, String> {
        let client = Client::connect(url, NoTls).map_err(|e| e.to_string())?;
        Ok(PgStore { client: RefCell::new(client), url: url.to_string(), master })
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
    /// tries again rather than panicking.
    fn ensure_connected(&self) {
        let alive = self.client.borrow_mut().simple_query("SELECT 1").is_ok();
        if !alive {
            if let Ok(fresh) = Client::connect(&self.url, NoTls) {
                *self.client.borrow_mut() = fresh;
            }
        }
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

    fn one_bytes(&self, sql: &str, params: &[&(dyn postgres::types::ToSql + Sync)]) -> Option<Vec<u8>> {
        self.ensure_connected();
        self.client.borrow_mut().query_opt(sql, params).ok().flatten().map(|r| r.get::<_, Vec<u8>>(0))
    }
}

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
    fn load_space(&self, name: &str) -> Option<Space> {
        self.ensure_connected();
        let wrapped = self.one_bytes("SELECT wrapped FROM spaces WHERE name = $1", &[&name])?;
        crate::wrap::unwrap_space(&wrapped, &self.master).ok()
    }

    /// A read error counts as closed: the safe answer for SR2 is refusal.
    fn sr2_closed(&self, space: &str) -> bool {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_opt("SELECT space FROM sr2_closed WHERE space = $1", &[&space])
            .map(|row| row.is_some())
            .unwrap_or(true)
    }

    fn close_sr2(&mut self, space: &str) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO sr2_closed (space) VALUES ($1) ON CONFLICT (space) DO NOTHING", &[&space]);
    }

    fn save_space(&mut self, space: Space) {
        self.ensure_connected();
        if let Ok(wrapped) = crate::wrap::wrap_space(&space, &self.master) {
            let _ = self.client.borrow_mut().execute(
                "INSERT INTO spaces (name, wrapped) VALUES ($1, $2)
                 ON CONFLICT (name) DO UPDATE SET wrapped = EXCLUDED.wrapped",
                &[&space.name, &wrapped]);
        }
    }

    fn record(&self, space: &str, conv: &str) -> Option<Vec<u8>> {
        self.ensure_connected();
        self.one_bytes("SELECT sealed FROM records WHERE space = $1 AND conversation = $2", &[&space, &conv])
    }

    fn save_trust_list(&mut self, space: &str, bytes: Vec<u8>) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO trust (space, signed_list) VALUES ($1, $2)
             ON CONFLICT (space) DO UPDATE SET signed_list = EXCLUDED.signed_list",
            &[&space, &bytes]);
    }

    fn load_trust_list(&self, space: &str) -> Option<Vec<u8>> {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_opt("SELECT signed_list FROM trust WHERE space = $1", &[&space])
            .ok().flatten().map(|r| r.get::<_, Vec<u8>>(0))
    }

    fn save_admin_key(&mut self, space: &str, key: Vec<u8>) {
        self.ensure_connected();
        // Pinned once: a later attempt to change the admin key is ignored.
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO admin_keys (space, admin) VALUES ($1, $2) ON CONFLICT (space) DO NOTHING",
            &[&space, &key]);
    }

    fn load_admin_key(&self, space: &str) -> Option<Vec<u8>> {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_opt("SELECT admin FROM admin_keys WHERE space = $1", &[&space])
            .ok().flatten().map(|r| r.get::<_, Vec<u8>>(0))
    }

    fn ping(&self) -> bool {
        self.ensure_connected();
        self.client.borrow_mut().simple_query("SELECT 1").is_ok()
    }

    fn list_conversations(&self, space: &str) -> Vec<String> {
        self.ensure_connected();
        let rows = self.client.borrow_mut()
            .query("SELECT conversation FROM records WHERE space = $1 ORDER BY conversation", &[&space])
            .unwrap_or_default();
        rows.iter().map(|r| r.get::<_, String>(0)).collect()
    }

    fn put_record(&mut self, space: &str, conv: &str, sealed: Vec<u8>) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO records (space, conversation, sealed) VALUES ($1, $2, $3)
             ON CONFLICT (space, conversation) DO UPDATE SET sealed = EXCLUDED.sealed",
            &[&space, &conv, &sealed]);
    }

    fn load_gate(&self, space: &str, machine: &str) -> Option<JoinGate> {
        self.ensure_connected();
        let state = self.one_bytes("SELECT state FROM gates WHERE space = $1 AND machine = $2", &[&space, &machine])?;
        JoinGate::from_bytes(&state, &self.master)
    }

    fn save_gate(&mut self, space: &str, machine: &str, gate: JoinGate) {
        self.ensure_connected();
        let state = gate.to_bytes(&self.master);
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO gates (space, machine, state) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET state = EXCLUDED.state",
            &[&space, &machine, &state]);
    }

    fn load_backup(&self, space: &str) -> Option<BackupPolicy> {
        self.ensure_connected();
        let row = self.client.borrow_mut()
            .query_opt("SELECT policy FROM backups WHERE space = $1", &[&space]).ok().flatten()?;
        serde_json::from_str(&row.get::<_, String>(0)).ok()
    }

    fn save_backup(&mut self, space: &str, policy: BackupPolicy) {
        self.ensure_connected();
        let text = serde_json::to_string(&policy).unwrap_or_default();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO backups (space, policy) VALUES ($1, $2)
             ON CONFLICT (space) DO UPDATE SET policy = EXCLUDED.policy",
            &[&space, &text]);
    }

    fn load_owner(&self, space: &str, machine: &str) -> Option<String> {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_opt("SELECT member FROM owners WHERE space = $1 AND machine = $2", &[&space, &machine])
            .ok().flatten().map(|r| r.get::<_, String>(0))
    }

    fn load_enrolled_at(&self, space: &str, machine: &str) -> Option<u64> {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_opt("SELECT at FROM enrolled WHERE space = $1 AND machine = $2", &[&space, &machine])
            .ok().flatten().map(|r| r.get::<_, i64>(0) as u64)
    }

    fn save_enrolled_at(&mut self, space: &str, machine: &str, at: u64) {
        self.ensure_connected();
        // Every code-confirmed enrolment starts a new renewal window; renewals never call this.
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO enrolled (space, machine, at) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET at = EXCLUDED.at",
            &[&space, &machine, &(at as i64)]);
    }

    fn save_owner(&mut self, space: &str, machine: &str, member: &str) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO owners (space, machine, member) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET member = EXCLUDED.member",
            &[&space, &machine, &member]);
    }

    fn load_device(&self, space: &str, machine: &str) -> Option<Vec<u8>> {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_opt("SELECT entry FROM devices WHERE space = $1 AND machine = $2", &[&space, &machine])
            .ok().flatten().map(|r| r.get::<_, Vec<u8>>(0))
    }

    fn save_device(&mut self, space: &str, machine: &str, entry: Vec<u8>) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO devices (space, machine, entry) VALUES ($1, $2, $3)
             ON CONFLICT (space, machine) DO UPDATE SET entry = EXCLUDED.entry",
            &[&space, &machine, &entry]);
    }
    fn devices(&self, space: &str) -> Vec<(String, Vec<u8>)> {
        self.ensure_connected();
        let rows = self.client.borrow_mut()
            .query("SELECT machine, entry FROM devices WHERE space = $1 ORDER BY machine", &[&space])
            .unwrap_or_default();
        rows.iter().map(|r| (r.get::<_, String>(0), r.get::<_, Vec<u8>>(1))).collect()
    }
    fn remove_device(&mut self, space: &str, machine: &str) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "DELETE FROM devices WHERE space = $1 AND machine = $2", &[&space, &machine]);
    }
    fn requests(&self, space: &str) -> Vec<JoinRequest> {
        self.ensure_connected();
        let rows = self.client.borrow_mut()
            .query("SELECT member, machine, entry, requested_at FROM requests WHERE space = $1 ORDER BY machine", &[&space])
            .unwrap_or_default();
        rows.iter().map(|r| JoinRequest {
            member: r.get::<_, String>(0),
            machine: r.get::<_, String>(1),
            entry: r.get::<_, Vec<u8>>(2),
            requested_at: r.get::<_, i64>(3) as u64,
        }).collect()
    }
    fn save_request(&mut self, space: &str, request: &JoinRequest) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO requests (space, machine, member, entry, requested_at) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (space, machine) DO UPDATE SET member = EXCLUDED.member, entry = EXCLUDED.entry,
                 requested_at = EXCLUDED.requested_at",
            &[&space, &request.machine, &request.member, &request.entry, &(request.requested_at as i64)]);
    }
    fn remove_request(&mut self, space: &str, machine: &str) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "DELETE FROM requests WHERE space = $1 AND machine = $2", &[&space, &machine]);
    }
    fn is_tombstoned(&self, space: &str, entry: &[u8]) -> bool {
        self.ensure_connected();
        self.client.borrow_mut()
            .query_one("SELECT EXISTS (SELECT 1 FROM tombstones WHERE space = $1 AND substring(entry FROM 1 FOR 64) = $2)",
                &[&space, &crate::membership::device_id(entry)])
            .map(|row| row.get::<_, bool>(0)).unwrap_or(false)
    }
    fn save_tombstone(&mut self, space: &str, entry: &[u8]) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO tombstones (space, entry) VALUES ($1, $2) ON CONFLICT (space, entry) DO NOTHING",
            &[&space, &entry]);
    }
    fn remove_tombstone(&mut self, space: &str, entry: &[u8]) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "DELETE FROM tombstones WHERE space = $1 AND substring(entry FROM 1 FOR 64) = $2",
            &[&space, &crate::membership::device_id(entry)]);
    }

    fn load_token_key(&self, space: &str) -> Option<[u8; 32]> {
        self.ensure_connected();
        self.load_space(space).and_then(|sp| sp.token_key())
    }

    fn load_machine(&self, space: &str, machine: &str) -> Option<MachineRecord> {
        self.ensure_connected();
        let row = self.client.borrow_mut().query_opt(
            &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE space = $1 AND machine = $2"),
            &[&space, &machine]).ok().flatten()?;
        Some(machine_from_row(&row))
    }

    fn save_machine(&mut self, m: &MachineRecord) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO machines (space, machine, name, reach, reach_source, platform, capabilities,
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
        self.ensure_connected();
        let rows = self.client.borrow_mut().query(
            &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE space = $1 ORDER BY machine"),
            &[&space]).unwrap_or_default();
        rows.iter().map(machine_from_row).collect()
    }

    fn remove_machine(&mut self, space: &str, machine: &str) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "DELETE FROM machines WHERE space = $1 AND machine = $2", &[&space, &machine]);
        let _ = self.client.borrow_mut().execute(
            "DELETE FROM summaries WHERE space = $1 AND machine = $2", &[&space, &machine]);
    }

    fn put_summary(&mut self, space: &str, machine: &str, version: u64, sealed: &[u8], updated: u64) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO summaries (space, machine, version, sealed, updated) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (space, machine) DO UPDATE SET version = EXCLUDED.version,
                 sealed = EXCLUDED.sealed, updated = EXCLUDED.updated",
            &[&space, &machine, &(version as i64), &sealed, &(updated as i64)]);
    }

    fn summary(&self, space: &str, machine: &str) -> Option<(u64, Vec<u8>)> {
        self.ensure_connected();
        let row = self.client.borrow_mut().query_opt(
            "SELECT version, sealed FROM summaries WHERE space = $1 AND machine = $2",
            &[&space, &machine]).ok().flatten()?;
        Some((row.get::<_, i64>(0) as u64, row.get::<_, Vec<u8>>(1)))
    }

    fn next_mail_seq(&mut self, space: &str, machine: &str) -> u64 {
        self.ensure_connected();
        self.client.borrow_mut().query_one(
            "UPDATE machines SET mail_seq = mail_seq + 1 WHERE space = $1 AND machine = $2 RETURNING mail_seq",
            &[&space, &machine]).map(|row| row.get::<_, i64>(0) as u64).unwrap_or(0)
    }

    fn save_mail(&mut self, mail: &MailRecord) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "INSERT INTO mail (space, machine, seq, client_id, sender, envelope, created, expires, delivered)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (space, machine, seq) DO UPDATE SET client_id = EXCLUDED.client_id,
                 sender = EXCLUDED.sender, envelope = EXCLUDED.envelope, created = EXCLUDED.created,
                 expires = EXCLUDED.expires, delivered = EXCLUDED.delivered",
            &[&mail.space, &mail.machine, &(mail.seq as i64), &mail.client_id, &mail.sender, &mail.envelope,
              &(mail.created as i64), &(mail.expires as i64), &mail.delivered]);
    }

    fn mail_for(&self, space: &str, machine: &str) -> Vec<MailRecord> {
        self.ensure_connected();
        let rows = self.client.borrow_mut().query(
            "SELECT space, machine, seq, client_id, sender, envelope, created, expires, delivered
             FROM mail WHERE space = $1 AND machine = $2 ORDER BY seq",
            &[&space, &machine]).unwrap_or_default();
        rows.iter().map(|row| MailRecord {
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
        self.ensure_connected();
        let seqs: Vec<i64> = seqs.iter().map(|s| *s as i64).collect();
        self.client.borrow_mut().execute(
            "DELETE FROM mail WHERE space = $1 AND machine = $2 AND seq = ANY($3)",
            &[&space, &machine, &seqs]).unwrap_or(0) as usize
    }

    fn mark_mail_delivered(&mut self, space: &str, machine: &str, seqs: &[u64]) {
        self.ensure_connected();
        let seqs: Vec<i64> = seqs.iter().map(|s| *s as i64).collect();
        let _ = self.client.borrow_mut().execute(
            "UPDATE mail SET delivered = TRUE WHERE space = $1 AND machine = $2 AND seq = ANY($3)",
            &[&space, &machine, &seqs]);
    }

    fn remove_mail_involving(&mut self, space: &str, machine: &str) {
        self.ensure_connected();
        let _ = self.client.borrow_mut().execute(
            "DELETE FROM mail WHERE space = $1 AND (machine = $2 OR sender = $2)", &[&space, &machine]);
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
