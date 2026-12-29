//! The addresses of this machine that a phone can dial, and what stands at them.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

/// Networks inside this machine: containers, virtual machines and cluster overlays. No phone is in them.
const INSIDE: &[&str] = &[
    "docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "cni", "flannel", "cali", "cilium", "vxlan", "kube", "nerdctl",
    "podman", "lxc", "lxd", "incus", "vethernet (wsl", "vethernet (default switch", "vethernet (nat",
];
const TUNNELS: &[&str] = &["wg", "tun", "tap", "utun", "tailscale", "zt", "zerotier", "nordlynx", "ppp", "wireguard", "openvpn"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Reaches a phone that is away, too.
    Vpn,
    Home,
    Public,
}

impl Kind {
    pub fn says(self) -> &'static str {
        match self {
            Kind::Vpn => "VPN: also away from home, while the phone is in the same VPN",
            Kind::Home => "home network: only while the phone is on the same Wi-Fi",
            Kind::Public => "public internet address",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub ip: Ipv4Addr,
    pub interface: String,
    pub kind: Kind,
}

/// One address of one interface, as the system lists it.
pub struct Listed {
    pub interface: String,
    pub ip: Ipv4Addr,
    pub prefix: u8,
    /// The system knows the interface for a tunnel, whatever its name.
    pub tunnel: bool,
}

/// This machine's addresses for a phone: VPN, then home network, then public.
pub fn all() -> Vec<Address> {
    let listed = if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(v4) => {
            Some(Listed { tunnel: is_tunnel(&i.name), interface: i.name, ip: v4.ip, prefix: v4.prefixlen })
        }
        if_addrs::IfAddr::V6(_) => None,
    });
    for_a_phone(listed)
}

fn for_a_phone(listed: impl Iterator<Item = Listed>) -> Vec<Address> {
    let starts = |name: &str, with: &[&str]| with.iter().any(|w| name.starts_with(w));
    let mut found: Vec<Address> = listed
        .filter(|l| !l.ip.is_loopback() && !l.ip.is_link_local() && !l.ip.is_unspecified())
        .filter(|l| !starts(&l.interface.to_lowercase(), INSIDE))
        .map(|l| {
            let shared = l.ip.octets()[0] == 100 && (64..128).contains(&l.ip.octets()[1]);
            // A single address without a network behind it is how WireGuard names a member.
            let vpn = l.tunnel || shared || starts(&l.interface.to_lowercase(), TUNNELS) || (l.prefix == 32 && l.ip.is_private());
            let kind = if vpn { Kind::Vpn } else if l.ip.is_private() { Kind::Home } else { Kind::Public };
            Address { ip: l.ip, interface: l.interface, kind }
        })
        .collect();
    found.sort_by_key(|a| a.kind);
    found.dedup_by_key(|a| a.ip);
    found
}

/// Linux: the interface has no hardware address of any kind (`ARPHRD_NONE`), as WireGuard and TUN devices.
fn is_tunnel(interface: &str) -> bool {
    const ARPHRD_NONE: &str = "65534";
    std::fs::read_to_string(format!("/sys/class/net/{interface}/type")).is_ok_and(|kind| kind.trim() == ARPHRD_NONE)
}

/// What answered at an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Bridge,
    /// It took the connection and closed it without a word: what a bridge does with a network it does not allow.
    Refused,
    Nothing,
    SomethingElse,
}

/// Knock as a phone does. A connection from this machine to its own address comes from that address, so it also shows
/// whether the bridge lets that network in.
pub fn knock(at: SocketAddr) -> Answer {
    const WAIT: Duration = Duration::from_secs(2);
    let Ok(mut stream) = TcpStream::connect_timeout(&at, WAIT) else { return Answer::Nothing };
    let hello = format!(
        "GET / HTTP/1.1\r\nHost: {at}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: c2VzeW5jLXBhaXItY2hlY2s=\r\n\r\n"
    );
    let _ = stream.set_read_timeout(Some(WAIT));
    let _ = stream.write_all(hello.as_bytes());
    let mut first = [0u8; 12];
    match stream.read_exact(&mut first) {
        Ok(()) if first == *b"HTTP/1.1 101" => Answer::Bridge,
        Ok(()) => Answer::SomethingElse,
        Err(e) if matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe) => {
            Answer::Refused
        }
        Err(_) => Answer::SomethingElse,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_phones_addresses_are_the_vpn_then_the_home_network_and_nothing_inside_the_machine() {
        let listed = [
            ("lo", "127.0.0.1", 8, false),
            ("enp8s0", "10.0.0.10", 24, false),
            ("office-vpn", "10.9.0.3", 32, false),
            ("flannel-wg", "10.42.3.0", 32, true),
            ("cni0", "10.42.3.1", 24, false),
            ("docker0", "172.17.0.1", 16, false),
            ("br-5f2c", "172.18.0.1", 16, false),
            ("br0", "10.0.0.7", 24, false),
            ("home", "10.8.0.2", 24, true),
            ("tailscale0", "100.101.1.2", 32, false),
            ("vEthernet (WSL (Hyper-V firewall))", "172.29.0.1", 20, false),
            ("eth9", "169.254.3.4", 16, false),
            ("eth1", "203.0.113.9", 24, false),
        ];
        let listed = listed.map(|(name, ip, prefix, tunnel)| Listed { interface: name.into(), ip: ip.parse().unwrap(), prefix, tunnel });
        let found: Vec<(String, Kind)> = for_a_phone(listed.into_iter()).into_iter().map(|a| (a.ip.to_string(), a.kind)).collect();
        let expected = [
            ("10.9.0.3", Kind::Vpn),
            ("10.8.0.2", Kind::Vpn),
            ("100.101.1.2", Kind::Vpn),
            ("10.0.0.10", Kind::Home),
            ("10.0.0.7", Kind::Home),
            ("203.0.113.9", Kind::Public),
        ];
        assert_eq!(found, expected.map(|(ip, kind)| (ip.to_string(), kind)));
    }

    #[test]
    fn a_knock_tells_a_bridge_from_a_closed_door_and_from_another_server() {
        let answers = |reply: &'static [u8]| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let at = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                if !reply.is_empty() {
                    let _ = stream.read(&mut [0u8; 1024]);
                    let _ = stream.write_all(reply);
                }
            });
            let answer = knock(at);
            server.join().unwrap();
            answer
        };
        assert_eq!(answers(b"HTTP/1.1 101 Switching Protocols\r\n\r\n"), Answer::Bridge);
        assert_eq!(answers(b"HTTP/1.1 404 Not Found\r\n\r\n"), Answer::SomethingElse);
        assert_eq!(answers(b""), Answer::Refused);
        // Port 1 is given to nobody; a port that was just free may be another test's by now.
        assert_eq!(knock(SocketAddr::from(([127, 0, 0, 1], 1))), Answer::Nothing);
    }
}
