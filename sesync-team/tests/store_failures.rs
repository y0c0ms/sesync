//! A database that refuses a write must never be answered "stored", and a request is kept whole or not at all. Over a
//! real Postgres (TEAM_TEST_PG) and the real routes: a trigger that raises on one table stands in for a full disk.
#[path = "common/mod.rs"]
mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use sesync_team::membership::{device_entry, enrol_message, Device, MemberList};
use sesync_team::pg::PgStore;
use sesync_team::server::{self, AppState, Clock};
use sesync_team::service::Service;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const ADMIN: &str = "Bearer admin-token-for-tests-0123456789abcdef";
const T0: u64 = 1_000_020;
const SPACE: &str = "team-f";

fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }

struct Rig { rt: tokio::runtime::Runtime, app: axum::Router, state: Arc<AppState<PgStore>>, db: postgres::Client }

impl Rig {
    /// The synchronous Postgres client runs its own runtime, so it is made here and used on blocking threads only.
    fn new(url: &str) -> Rig {
        let store = PgStore::connect(url, [5u8; 32]).unwrap();
        store.migrate().unwrap();
        let clock: Clock = Arc::new(|| T0);
        let state = Arc::new(AppState { service: Mutex::new(Service::new(store)), clock, metrics: Default::default(),
            admin_token: ADMIN.strip_prefix("Bearer ").map(str::to_string) });
        Rig {
            rt: tokio::runtime::Runtime::new().unwrap(),
            app: server::router(state.clone()), state,
            db: postgres::Client::connect(url, postgres::NoTls).unwrap(),
        }
    }

    fn post(&self, uri: &str, auth: Option<&str>, body: Vec<u8>) -> (StatusCode, serde_json::Value) {
        self.rt.block_on(async {
            let mut b = Request::builder().method("POST").uri(uri).header("content-type", "application/json");
            if let Some(a) = auth { b = b.header("authorization", a); }
            let resp = self.app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
            let st = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (st, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
        })
    }

    fn json(&self, uri: &str, auth: Option<&str>, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        self.post(uri, auth, body.to_string().into_bytes())
    }

    /// From now on every write to `table` fails, and nothing else does.
    fn break_table(&mut self, table: &str) {
        self.db.batch_execute(&format!(
            "CREATE OR REPLACE FUNCTION refuse() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'disk full'; END $$ LANGUAGE plpgsql;
             CREATE TRIGGER refuse BEFORE INSERT OR UPDATE OR DELETE ON {table} FOR EACH ROW EXECUTE FUNCTION refuse();")).unwrap();
    }

    fn mend_table(&mut self, table: &str) {
        self.db.batch_execute(&format!("DROP TRIGGER refuse ON {table};")).unwrap();
    }

    fn create_team(&self, admin: &Device) -> (StatusCode, serde_json::Value) {
        let entry = device_entry(admin);
        self.json("/admin/team", Some(ADMIN), serde_json::json!({"space": SPACE, "members": ["alice"],
            "admin_public": hex(&admin.public_key()), "devices": [hex(&entry)],
            "signed_list": hex(&MemberList::new(1, vec![entry]).for_space(SPACE).sign(admin).to_bytes())}))
    }

    fn join(&self, machine: &str, device: &Device) -> String {
        let secret = self.state.service.lock().unwrap().space_secret(SPACE).unwrap();
        let code = sesync_team::totp::code_at(&secret, T0);
        let entry = device_entry(device);
        let proof = device.sign(&enrol_message(SPACE, "alice", machine, &code, &entry));
        let (st, j) = self.json("/enrol", None, serde_json::json!({"space": SPACE, "member": "alice", "machine": machine,
            "code": code, "device": hex(&entry), "proof": hex(&proof)}));
        assert!(st.is_success(), "{j}");
        format!("Bearer {}", j["token"].as_str().unwrap())
    }

    fn publish(&self, admin: &Device, version: u64, devices: &[&Device]) -> (StatusCode, serde_json::Value) {
        let list = MemberList::new(version, devices.iter().map(|d| device_entry(d)).collect()).for_space(SPACE).sign(admin);
        self.json("/admin/list", Some(ADMIN), serde_json::json!({"space": SPACE, "signed_list": hex(&list.to_bytes())}))
    }

    fn count(&mut self, table: &str) -> i64 {
        self.db.query_one(&format!("SELECT COUNT(*) FROM {table}"), &[]).unwrap().get(0)
    }
}

#[test]
fn a_record_the_database_refused_is_not_answered_stored() {
    let Some(url) = common::pg_url() else { return };
    let mut rig = Rig::new(&common::fresh_schema(&url, "t_fail_record"));
    let (admin, laptop) = (Device::generate(), Device::generate());
    assert_eq!(rig.create_team(&admin).0, StatusCode::OK);
    let auth = rig.join("laptop", &laptop);
    assert_eq!(rig.publish(&admin, 2, &[&admin, &laptop]).0, StatusCode::OK);
    let lease = serde_json::json!({"space": SPACE, "conversation": "ses_1", "machine": "laptop"});
    let (st, j) = rig.json("/lease/acquire", Some(&auth), lease);
    assert_eq!(st, StatusCode::OK, "{j}");
    let version = j["version"].as_u64().unwrap();
    let record = sesync_team::signed_records::seal_record(&laptop, 2, version, SPACE, "ses_1", b"sealed").unwrap();
    let uri = format!("/record/sealed?space={SPACE}&conversation=ses_1&machine=laptop&version={version}");

    rig.break_table("records");
    let (st, j) = rig.post(&uri, Some(&auth), record.clone());
    assert_eq!(rig.count("records"), 0);
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "nothing was stored, and the client was told: {j}");
    rig.mend_table("records");
    let (st, j) = rig.post(&uri, Some(&auth), record);
    assert_eq!(st, StatusCode::OK, "the same write works once the database does: {j}");
    assert_eq!(rig.count("records"), 1);
}

#[test]
fn a_revoke_that_could_not_be_stored_whole_is_refused_and_changes_nothing() {
    let Some(url) = common::pg_url() else { return };
    let mut rig = Rig::new(&common::fresh_schema(&url, "t_fail_revoke"));
    let (admin, laptop) = (Device::generate(), Device::generate());
    assert_eq!(rig.create_team(&admin).0, StatusCode::OK);
    let auth = rig.join("laptop", &laptop);
    assert_eq!(rig.publish(&admin, 2, &[&admin, &laptop]).0, StatusCode::OK);
    for table in ["trust", "tombstones", "devices"] {
        rig.break_table(table);
        let (st, j) = rig.publish(&admin, 3, &[&admin]);
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{table}: the admin must not read a half-stored revoke as done: {j}");
        rig.mend_table(table);
        let (_, j) = rig.json("/list", Some(&auth), serde_json::json!({"space": SPACE, "machine": "laptop"}));
        assert_eq!(j["version"], 2, "{table}: list, tombstones and bindings move together: {j}");
        assert_eq!(rig.count("tombstones"), 0, "{table}");
    }
    assert_eq!(rig.publish(&admin, 3, &[&admin]).0, StatusCode::OK, "the retry works");
    let (st, _) = rig.json("/list", Some(&auth), serde_json::json!({"space": SPACE, "machine": "laptop"}));
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[test]
fn a_team_is_created_whole_or_not_at_all() {
    let Some(url) = common::pg_url() else { return };
    let mut rig = Rig::new(&common::fresh_schema(&url, "t_fail_create"));
    let admin = Device::generate();
    for table in ["spaces", "admin_keys", "trust"] {
        rig.break_table(table);
        let (st, j) = rig.create_team(&admin);
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{table}: {j}");
        assert!(j.get("otpauth_uri").is_none(), "{table}: no authenticator secret of a team that does not exist: {j}");
        rig.mend_table(table);
        assert_eq!((rig.count("spaces"), rig.count("admin_keys")), (0, 0), "{table}: a team without its list would admit by code alone");
    }
    assert_eq!(rig.create_team(&admin).0, StatusCode::OK, "the name is still free");
}

#[test]
fn a_machine_name_postgres_cannot_hold_is_refused() {
    let Some(url) = common::pg_url() else { return };
    let rig = Rig::new(&common::fresh_schema(&url, "t_fail_name"));
    let (admin, laptop) = (Device::generate(), Device::generate());
    assert_eq!(rig.create_team(&admin).0, StatusCode::OK);
    let auth = rig.join("laptop", &laptop);
    assert_eq!(rig.publish(&admin, 2, &[&admin, &laptop]).0, StatusCode::OK);
    let entry = device_entry(&laptop);
    let register = |name: &str| rig.json("/v1/machines/register", Some(&auth), serde_json::to_value(
        sesync_protocol::registry::RegisterRequest {
            space: SPACE.into(), machine: "laptop".into(), name: name.into(), reach: Default::default(),
            reach_source: Default::default(), platform: "linux".into(), capabilities: vec![], direct_endpoint: String::new(),
            box_pub: entry[32..64].to_vec(), kem_pub: vec![], kem_sig: vec![], inbound_at: 0,
        }).unwrap());
    let (st, j) = register("a\u{0}b");
    assert_eq!(st, StatusCode::BAD_REQUEST, "it was answered created and never stored: {j}");
    let (st, j) = register("my laptop");
    assert_eq!(st, StatusCode::OK, "{j}");
}
