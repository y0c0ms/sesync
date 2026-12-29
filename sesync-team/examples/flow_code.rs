//! Helper for the local flow check: prints only the current 6-digit code for a team, so an
//! operator-style join can be exercised without ever printing the team secret. Needs
//! TEAM_FLOW_PG, TEAM_FLOW_SPACE and TEAM_FLOW_KEY (the master key file). Run: `cargo run --example flow_code`.
use sesync_team::pg::PgStore;
use sesync_team::service::Service;
use sesync_team::totp::code_at;

fn main() {
    let (Some(url), Some(space)) = (std::env::var("TEAM_FLOW_PG").ok(), std::env::var("TEAM_FLOW_SPACE").ok())
        else { eprintln!("set TEAM_FLOW_PG, TEAM_FLOW_SPACE and TEAM_FLOW_KEY"); std::process::exit(2) };
    let key = std::fs::read(std::env::var("TEAM_FLOW_KEY").unwrap()).unwrap();
    let master: [u8; 32] = key.as_slice().try_into().unwrap();
    let svc = Service::new(PgStore::connect(&url, master).unwrap());
    let secret = svc.space_secret(&space).expect("team exists");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    println!("CODE={}", code_at(&secret, now));
}
