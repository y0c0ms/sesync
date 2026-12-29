//! The Postgres store when the database goes away or stops answering. Runs only with TEAM_TEST_PG.

use sesync_team::pg::PgStore;
use sesync_team::service::Service;
use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn url() -> Option<String> {
    let url = std::env::var("TEAM_TEST_PG").ok();
    if url.is_none() {
        assert!(
            std::env::var("TEAM_REQUIRE_PG").is_err(),
            "TEAM_REQUIRE_PG is set and TEAM_TEST_PG is not"
        );
        eprintln!("skipped: set TEAM_TEST_PG to a throwaway Postgres URL");
    }
    url
}

fn fresh(url: &str, schema: &str) -> (Service<PgStore>, postgres::Client) {
    let mut admin = postgres::Client::connect(url, postgres::NoTls).expect("connect for schema setup");
    admin
        .batch_execute(&format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}; SET search_path TO {schema};"
        ))
        .expect("create test schema");
    let store = PgStore::connect(&with_schema(url, schema), [5u8; 32]).expect("connect to the test database");
    store.reset().expect("reset the test schema");
    (Service::new(store), admin)
}

fn with_schema(url: &str, schema: &str) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}options=-c%20search_path%3D{schema}")
}

/// A forwarder to the database that can be taken down and brought back.
struct Proxy {
    address: String,
    down: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Proxy {
    fn start(target: String) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (down, open) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        let (d, o) = (Arc::clone(&down), Arc::clone(&open));
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                if d.load(Ordering::SeqCst) {
                    continue;
                }
                let server = TcpStream::connect(&target).unwrap();
                o.lock()
                    .unwrap()
                    .extend([client.try_clone().unwrap(), server.try_clone().unwrap()]);
                for (mut from, mut to) in [
                    (client.try_clone().unwrap(), server.try_clone().unwrap()),
                    (server, client),
                ] {
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut from, &mut to);
                        let _ = to.flush();
                        let _ = to.shutdown(Shutdown::Both);
                    });
                }
            }
        });
        Proxy { address, down, open }
    }

    fn take_down(&self) {
        self.down.store(true, Ordering::SeqCst);
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

#[test]
fn a_request_whose_begin_failed_writes_nothing() {
    let Some(url) = url() else { return };
    let (_, mut admin) = fresh(&url, "t_begin_fails");
    let authority = url
        .split('@')
        .nth(1)
        .unwrap()
        .split(['/', '?'])
        .next()
        .unwrap()
        .to_string();
    let proxy = Proxy::start(authority.clone());
    let through = url.replace(&authority, &proxy.address);
    let mut s = Service::new(PgStore::connect(&with_schema(&through, "t_begin_fails"), [5u8; 32]).unwrap());
    proxy.take_down();
    let down = Arc::clone(&proxy.down);
    // The database is back right after the failed BEGIN, before the request's first statement.
    let answer = s.transact(|s| {
        down.store(false, Ordering::SeqCst);
        s.create_space("late", &["alice"])
    });
    assert!(answer.is_err(), "the request is answered unavailable");
    let n: i64 = admin.query_one("SELECT count(*) FROM spaces", &[]).unwrap().get(0);
    assert_eq!(n, 0, "and nothing of it was kept");
}

#[test]
fn a_statement_that_never_finishes_ends_the_request() {
    let Some(url) = url() else { return };
    let (mut s, mut admin) = fresh(&url, "t_stuck");
    let mut lock = admin.transaction().unwrap();
    lock.batch_execute("LOCK TABLE spaces IN ACCESS EXCLUSIVE MODE")
        .unwrap();
    let (sent, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || sent.send(s.transact(|s| s.create_space("stuck", &["alice"])).is_err()));
    let unavailable = answer.recv_timeout(Duration::from_secs(35));
    drop(lock);
    assert_eq!(unavailable, Ok(true), "the request gives up on its own");
}
