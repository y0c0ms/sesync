//! What a WebSocket upgrade must say before it is accepted: it asks for this machine by one of its own names, and it does
//! not come from a web page.
//!
//! A browser lets any page open a WebSocket to any address and says in `Origin` which page it was. React Native (the
//! app) sends the bridge's own address there, `sesync machine` sends nothing. Comparing `Origin` with `Host` alone is not
//! enough: a page whose DNS name was pointed at this machine sends the same name in both. So `Host` has to be a name
//! this machine really has: one of its addresses, its hostname, loopback, or one of `hosts` in the settings (what a
//! reverse proxy or a DNS name needs).

use super::settings;
use std::net::IpAddr;
use std::path::Path;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request};
use tokio_tungstenite::tungstenite::http::{header, HeaderName, Response, StatusCode};

/// A host with the port it was written with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub host: String,
    pub port: Option<u16>,
}

impl Named {
    /// `name`, `name:port`, `192.0.2.1:6768` or `[2001:db8::1]:6768`. None for anything else.
    pub fn parse(text: &str) -> Option<Named> {
        let (host, port) = match text.strip_prefix('[') {
            Some(v6) => {
                let (ip, rest) = v6.split_once(']')?;
                ip.parse::<std::net::Ipv6Addr>().ok()?;
                (ip, if rest.is_empty() { None } else { Some(rest.strip_prefix(':')?) })
            }
            None => match text.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (text, None),
            },
        };
        let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') || (c == ':' && text.starts_with('['));
        if host.is_empty() || !host.chars().all(plain) {
            return None;
        }
        let port = match port {
            Some(digits) if digits.bytes().all(|b| b.is_ascii_digit()) => Some(digits.parse().ok()?),
            Some(_) => return None,
            None => None,
        };
        Some(Named { host, port })
    }

    /// The host of an address such as `ws://192.0.2.1:6768/path`.
    pub fn of_url(url: &str) -> Option<Named> {
        Named::parse(url.split_once("://")?.1.split(['/', '?', '#']).next()?)
    }
}

/// Refuse an upgrade that a web page made, or one for a name that is not this machine's.
// The error is tungstenite's own response type, which its callback wants by value.
#[allow(clippy::result_large_err)]
pub fn check(request: &Request, dir: &Path, reached_at: IpAddr) -> Result<(), ErrorResponse> {
    let all = |name: HeaderName| request.headers().get_all(name).iter().map(|v| v.to_str().ok()).collect::<Vec<_>>();
    judge(&all(header::HOST), &all(header::ORIGIN), |named| is_ours(named, dir, reached_at)).map_err(|reason| {
        let mut response = Response::new(Some(reason));
        *response.status_mut() = StatusCode::FORBIDDEN;
        response
    })
}

/// The rule itself. Each header as often as it was sent; None is one that is not text.
fn judge(host: &[Option<&str>], origin: &[Option<&str>], ours: impl Fn(&Named) -> bool) -> Result<(), String> {
    let [Some(host_text)] = host else { return Err("the request does not name one host".into()) };
    let Some(host) = Named::parse(host_text).filter(|named| ours(named)) else {
        return Err(format!(
            "the request asks for {}, which is no name of this computer. If it is one, add it to \"hosts\" in the bridge's settings.json",
            shown(host_text)
        ));
    };
    match origin {
        [] => Ok(()),
        [Some(origin)] if own_origin(origin, &host) => Ok(()),
        [Some(origin)] => Err(format!("a web page asks ({})", shown(origin))),
        _ => Err("the request does not name one origin".into()),
    }
}

/// Whether `origin` is the very address the request asks for, as React Native writes it.
fn own_origin(origin: &str, host: &Named) -> bool {
    let (default, rest) = match origin.split_once("://") {
        Some(("http", rest)) => (80, rest),
        Some(("https", rest)) => (443, rest),
        _ => return false,
    };
    let Some(origin) = Named::parse(rest) else { return false };
    // `Host` leaves the default port out, and which one that is only the proxy in front knows.
    origin.host == host.host && (origin.port == host.port || (host.port.is_none() && origin.port.unwrap_or(default) == default))
}

/// Text from a stranger, cut and escaped for the log and the answer.
fn shown(text: &str) -> String {
    format!("{:?}", text.chars().take(80).collect::<String>())
}

/// Whether this machine is known by that name. `reached_at` is the address the connection came in on.
pub fn is_ours(named: &Named, dir: &Path, reached_at: IpAddr) -> bool {
    if let Ok(ip) = named.host.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        if ip.is_loopback() || ip == reached_at.to_canonical() || has_address(ip) {
            return true;
        }
    } else if named.host == "localhost" || is_hostname(&named.host) {
        return true;
    }
    listed(named, dir)
}

fn has_address(ip: IpAddr) -> bool {
    if_addrs::get_if_addrs().is_ok_and(|all| all.iter().any(|i| i.ip().to_canonical() == ip))
}

/// The machine's hostname, alone or as mDNS spells it. Not with any other domain: whoever owns a domain can point
/// `<hostname>.their-domain` at this machine.
fn is_hostname(host: &str) -> bool {
    let own = settings::hostname().to_ascii_lowercase();
    host == own || host.strip_suffix(".local") == Some(&own)
}

/// The names in the settings: `hosts`, and the addresses the file gives to phones and viewers. Read again each time, so
/// a name works as soon as it is in the file.
fn listed(named: &Named, dir: &Path) -> bool {
    let settings = match settings::load(dir) {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("bridge: cannot look up {} in the settings: {e}", named.host);
            return false;
        }
    };
    let addresses = [settings.endpoint.as_deref(), settings.direct_endpoint()];
    let own = addresses.into_iter().flatten().filter_map(Named::of_url).map(|named| Named { port: None, ..named });
    let hosts = settings.hosts.iter().flatten().filter_map(|text| Named::parse(text));
    let is = |known: &Named| known.host == named.host && (known.port.is_none() || known.port == named.port);
    let known: Vec<Named> = own.chain(hosts).collect();
    known.iter().any(is)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(host: &str, origin: Option<&str>) -> Result<(), String> {
        let ours = |named: &Named| ["192.0.2.1", "sesync.example.net", "2001:db8::1"].contains(&named.host.as_str());
        judge(&[Some(host)], &origin.map(Some).into_iter().collect::<Vec<_>>(), ours)
    }

    #[test]
    fn a_client_without_an_origin_and_the_app_with_the_bridges_own_are_let_in() {
        for (host, origin) in [
            ("192.0.2.1:6768", None),
            ("192.0.2.1:6768", Some("http://192.0.2.1:6768")),
            ("[2001:db8::1]:6768", Some("http://[2001:db8::1]:6768")),
            // A proxy that ends the TLS: the app sends https, the bridge sees plain HTTP.
            ("sesync.example.net", Some("https://sesync.example.net")),
            ("sesync.example.net", Some("https://sesync.example.net:443")),
            ("Sesync.Example.net.", Some("https://sesync.example.net")),
            ("sesync.example.net:8443", Some("https://sesync.example.net:8443")),
        ] {
            assert_eq!(verdict(host, origin), Ok(()), "{host} {origin:?}");
        }
    }

    #[test]
    fn a_web_page_is_refused_wherever_it_comes_from() {
        for origin in [
            "https://evil.example", "null", "file://", "", "http://192.0.2.1", "http://192.0.2.1:8080", "https://192.0.2.1:6768.evil.example",
            "http://192.0.2.1:6768@evil.example", "http://192.0.2.1:6768/", "chrome-extension://abc", "ws://192.0.2.1:6768",
        ] {
            assert!(verdict("192.0.2.1:6768", Some(origin)).is_err(), "{origin}");
        }
        assert!(verdict("sesync.example.net", Some("https://sesync.example.net:8443")).is_err(), "another port is another site");
    }

    #[test]
    fn a_name_that_was_pointed_at_this_machine_is_refused_though_its_origin_matches() {
        assert!(verdict("evil.example:6768", Some("http://evil.example:6768")).unwrap_err().contains("hosts"));
        for host in ["", "192.0.2.9:6768", "192.0.2.1:x", "192.0.2.1:99999", "user@192.0.2.1", "192.0.2.1 evil", "[::1", "2001:db8::1"] {
            assert!(verdict(host, None).is_err(), "{host}");
        }
        let ours = |_: &Named| true;
        assert!(judge(&[], &[], ours).is_err(), "no host");
        assert!(judge(&[Some("a"), Some("b")], &[], ours).is_err(), "two hosts");
        assert!(judge(&[Some("a")], &[Some("http://a"), Some("http://evil.example")], ours).is_err(), "two origins");
        assert!(judge(&[Some("a")], &[None], ours).is_err(), "an origin that is not text");
    }

    #[test]
    fn a_strangers_text_reaches_the_log_short_and_on_one_line() {
        let reason = verdict(&format!("x\nbridge: 192.0.2.9 authenticated{}", "y".repeat(500)), None).unwrap_err();
        assert!(!reason.contains('\n') && reason.len() < 300, "{reason}");
    }

    #[test]
    fn this_machines_own_names_and_those_in_the_settings_are_ours() {
        let dir = std::env::temp_dir().join(format!("sesync-bridge-hosts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reached_at: IpAddr = "192.0.2.1".parse().unwrap();
        let ours = |text: &str| is_ours(&Named::parse(text).unwrap(), &dir, reached_at);
        for name in ["127.0.0.1:6768", "127.9.9.9", "[::1]:6768", "localhost:6768", "192.0.2.1:6768"] {
            assert!(ours(name), "{name}");
        }
        for name in ["192.0.2.2:6768", "sesync.example.net", "box.example.net:9000", "localhost.evil.example"] {
            assert!(!ours(name), "{name}");
        }
        let hostname = settings::hostname();
        if Named::parse(&hostname).is_some() {
            assert!(ours(&hostname) && ours(&format!("{hostname}.local:6768")));
            assert!(!ours(&format!("{hostname}.evil.example")));
        }
        // No restart: the file is read when a name is not known.
        std::fs::write(settings::path(&dir),
            r#"{"endpoint":"ws://phone.example.net:6768","hosts":["sesync.example.net","box.example.net:9000"]}"#).unwrap();
        for name in ["sesync.example.net", "sesync.example.net:8443", "phone.example.net:6768", "box.example.net:9000"] {
            assert!(ours(name), "{name}");
        }
        assert!(!ours("box.example.net:9001"));
        std::fs::write(settings::path(&dir), "{").unwrap();
        assert!(!ours("sesync.example.net"), "a broken file lets nobody in");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
