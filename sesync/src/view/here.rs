//! The computer the viewer runs on, when it has a bridge of its own: its sessions are in the list like any other's. The
//! viewer pairs with that bridge by itself, since both are the same user's on the same computer, and keeps the pairing in
//! a file of its own (`<config>/view-here.json`), so that `sesync machine list` and the TUI stay as they are. It is a
//! device like any other: `sesync bridge devices` names it and `sesync bridge revoke` ends it.

use crate::bridge::phone_address::{knock, Answer};
use crate::bridge::{devices, keys, settings};
use crate::machines::store::{self, Machine};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;

/// The name the pairing has in the bridge's list of devices.
const LABEL: &str = "sesync view on this computer";

/// This computer as a machine, when it has a bridge (on `port`). `known` are the machines saved by hand: a bridge that
/// is one of them needs no second pairing, and its name says which.
pub fn machine(config_dir: &Path, port: u16, known: &[Machine]) -> Result<Option<Machine>, String> {
    let bridge = config_dir.join("bridge");
    let key = bridge.join("server.key");
    if !key.exists() {
        return Ok(None);
    }
    let public_key_b64 = keys::load_or_create(&key)?.public_key_b64();
    if let Some(same) = known.iter().find(|m| m.public_key_b64 == public_key_b64) {
        return Ok(Some(same.clone()));
    }
    let endpoint = format!("ws://127.0.0.1:{port}");
    let path = config_dir.join("view-here.json");
    let saved = || Ok::<_, String>(store::load(&path)?.into_iter().find(|m| m.public_key_b64 == public_key_b64));
    if let Some(machine) = saved()? {
        if machine.address() != endpoint {
            store::set_local_endpoint(&path, &machine.name, Some(&endpoint))?;
        }
        return saved();
    }
    // Only a bridge that runs is paired with: one that was set up once and never used stays out of the list.
    if knock(SocketAddr::from((Ipv4Addr::LOCALHOST, port))) != Answer::Bridge {
        return Ok(None);
    }
    let name = free_name(&store::sanitize_name(&settings::hostname()), known);
    let (_, token) = devices::create(&bridge, LABEL, devices::Kind::Machine, devices::now_secs())?;
    let offer = crate::bridge::offer::Offer { endpoint, device_token: token, public_key_b64: public_key_b64.clone() };
    store::add(&path, &name, &offer)?;
    saved()
}

/// `name`, or with a number when a saved machine has it already.
fn free_name(name: &str, known: &[Machine]) -> String {
    let taken = |n: &str| known.iter().any(|m| m.name == n);
    if !taken(name) {
        return name.to_string();
    }
    (2..).map(|n| format!("{}-{n}", name.chars().take(28).collect::<String>())).find(|n| !taken(n)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_without_a_bridge_is_not_in_the_list_and_nothing_is_made() {
        let dir = std::env::temp_dir().join(format!("sesync-view-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(machine(&dir, 1, &[]), Ok(None));
        assert!(!dir.exists());
        // One that was set up and does not run: no pairing is made for it.
        std::fs::create_dir_all(dir.join("bridge")).unwrap();
        keys::load_or_create(&dir.join("bridge/server.key")).unwrap();
        assert_eq!(machine(&dir, 1, &[]), Ok(None));
        assert_eq!(devices::list(&dir.join("bridge")), Ok(vec![]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_that_is_taken_gets_a_number() {
        let named = |name: &str| Machine {
            name: name.into(),
            endpoint: String::new(),
            device_token: String::new(),
            public_key_b64: String::new(),
            grant_device_id: None,
            local_endpoint: None,
            reach: None,
            saved_in: None,
        };
        assert_eq!(free_name("pc", &[named("lap")]), "pc");
        assert_eq!(free_name("pc", &[named("pc"), named("pc-2")]), "pc-3");
    }
}
