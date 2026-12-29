//! Caller tokens. Every route needs a token issued to one (member, machine) pair, valid for
//! a bounded time and signed with a server key. A token for one machine does not work on
//! another, and a token from a different issuer is refused.
//! Format: <member>|<machine>|<expiry>|<hex HMAC-SHA256 over those fields>.

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

fn sign(key: &[u8; 32], body: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(body.as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn issue_token(key: &[u8; 32], member: &str, machine: &str, expires_at: u64) -> String {
    let body = format!("{member}|{machine}|{expires_at}");
    format!("{body}|{}", sign(key, &body))
}

/// The expiry a token carries, read without checking its signature. For the holder only, to
/// renew ahead of time; the server never trusts this value without `check_token`.
pub fn expiry_of(token: &str) -> Option<u64> {
    let parts: Vec<&str> = token.split('|').collect();
    if parts.len() != 4 {
        return None;
    }
    parts[2].parse().ok()
}

/// A token whose signature verified: what it was issued for.
struct Issued<'a> {
    member: &'a str,
    machine: &'a str,
    expires: u64,
}

/// Split a token and check its signature, before any of its fields is believed. The signature is compared in constant
/// time, so the time a refusal takes says nothing about how much of a guessed signature was right.
fn verified<'a>(key: &[u8; 32], token: &'a str) -> Result<Issued<'a>, AuthError> {
    let parts: Vec<&str> = token.split('|').collect();
    let [member, machine, expires, signature] = parts[..] else {
        return Err(AuthError::Malformed);
    };
    let expected = sign(key, &format!("{member}|{machine}|{expires}"));
    if !crate::server::constant_time_eq(expected.as_bytes(), signature.as_bytes()) {
        return Err(AuthError::BadSignature);
    }
    Ok(Issued { member, machine, expires: expires.parse().map_err(|_| AuthError::Malformed)? })
}

/// Check a token's signature and machine, ignoring its expiry. Used only for renewal: a token
/// that expired a few minutes ago still proves the machine holds it, and the renewal checks the
/// enrolment window separately. Never use this to grant access on its own.
pub fn check_token_ignoring_expiry(key: &[u8; 32], token: &str, machine: &str) -> Result<String, AuthError> {
    let issued = verified(key, token)?;
    if issued.machine != machine {
        return Err(AuthError::WrongMachine);
    }
    Ok(issued.member.to_string())
}

/// Check a token presented by `machine` at `now`. Returns the member on success.
pub fn check_token(key: &[u8; 32], token: &str, machine: &str, now: u64) -> Result<String, AuthError> {
    let issued = verified(key, token)?;
    if issued.machine != machine {
        return Err(AuthError::WrongMachine);
    }
    if now >= issued.expires {
        return Err(AuthError::Expired);
    }
    Ok(issued.member.to_string())
}

/// Check a token's signature and expiry without the caller naming its machine, and return the
/// member and machine it was issued to. A viewer route that reads another machine's data has no
/// machine of its own in the request, so it must learn the token's machine here and then require
/// that machine's device to be listed.
pub fn check_token_any(key: &[u8; 32], token: &str, now: u64) -> Result<(String, String), AuthError> {
    let issued = verified(key, token)?;
    if now >= issued.expires {
        return Err(AuthError::Expired);
    }
    Ok((issued.member.to_string(), issued.machine.to_string()))
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthError {
    Malformed,
    BadSignature,
    WrongMachine,
    Expired,
}
