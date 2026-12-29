//! `sesync team reseal <team>`: re-seal the team's stored SR2 records as SR3. It runs on a machine that is a
//! member of the team (its credential reads and leases the records), and it is resumable and idempotent: a
//! record already SR3 is left alone, so a second run finishes what a first run could not. `--dry-run` reads
//! and checks every record and writes nothing.
//!
//! Each write happens under the conversation's lease, and the content is read again under that lease, so a
//! record another machine wrote in the meantime is never overwritten from an older copy. The record is
//! sealed at the lease's version, exactly as a push is, so readers' sequence floors are not disturbed.
//! Records this machine cannot open under the current member list are listed and left as they are; the
//! writer's machine re-seals them on its next push.

use crate::device_keys::{load_or_create, DeviceFile};
use crate::sealed::{open_stored_for_writer, seal_for_devices, Trust};
use crate::team_join;
use crate::team_pass::why_unreadable;
use crate::team_push::{HttpTeam, PushError, TeamRemote};
use crate::team_watch::{fetch_and_verify, HttpRecords};
use crate::team_pull_verified::RecordSource;
use sesync_team::signed_records::{format_of, Binding, Format};
use std::path::Path;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ResealReport {
    pub conversations: usize,
    /// Already SR3 when read: nothing to do.
    pub already_sr3: usize,
    /// SR2 records re-sealed as SR3. In a dry run, the records that would be.
    pub resealed: usize,
    /// (conversation, why) for each SR2 record this machine cannot open under the current list.
    pub unreadable: Vec<(String, String)>,
    /// Conversations another machine holds the lease for. Run again later.
    pub busy: Vec<String>,
    /// (conversation, why) for a read or write the server or the seal refused.
    pub failed: Vec<(String, String)>,
    pub dry_run: bool,
}

impl ResealReport {
    /// Every conversation's record is SR3 now, or would be after a real run: nothing is busy, unreadable or failed.
    pub fn complete(&self) -> bool {
        self.unreadable.is_empty() && self.busy.is_empty() && self.failed.is_empty()
    }
}

/// Re-seal each listed conversation's SR2 record as SR3. Errors are per conversation and never stop the run.
pub fn reseal_team<R: TeamRemote>(remote: &R, space: &str, conversations: &[String], writer: &DeviceFile,
                                  trust: &Trust, dry_run: bool) -> ResealReport
{
    let mut report = ResealReport { conversations: conversations.len(), dry_run, ..Default::default() };
    for conv in conversations {
        if dry_run {
            check_one(remote, space, conv, writer, trust, &mut report);
        } else {
            reseal_one(remote, space, conv, writer, trust, &mut report);
        }
    }
    report
}

/// Read a conversation's stored record and say what it is: nothing to do, a record to re-seal (the
/// plaintext it opened to), or one this machine cannot use. Holds no lease.
enum Stored {
    /// No record for the conversation.
    Missing,
    AlreadySr3,
    /// An SR2 record and the session text it opens to. The text is never logged.
    Sr2 { plain: Vec<u8> },
    Unreadable(String),
}

fn read_one<R: TeamRemote>(remote: &R, space: &str, conv: &str, writer: &DeviceFile, trust: &Trust)
    -> Result<Stored, PushError>
{
    let Some(bytes) = remote.stored(space, conv)? else { return Ok(Stored::Missing) };
    match format_of(&bytes) {
        Some(Format::Sr3) => Ok(Stored::AlreadySr3),
        Some(Format::Sr2) => {
            let expect = Binding { space: space.to_string(), conversation: conv.to_string(), min_sequence: 0 };
            Ok(match open_stored_for_writer(writer, trust, &expect, &bytes) {
                Ok(plain) => Stored::Sr2 { plain },
                Err(e) => Stored::Unreadable(why_unreadable(&e)),
            })
        }
        None => Ok(Stored::Unreadable("it is not a signed record".into())),
    }
}

fn check_one<R: TeamRemote>(remote: &R, space: &str, conv: &str, writer: &DeviceFile, trust: &Trust,
                            report: &mut ResealReport)
{
    match read_one(remote, space, conv, writer, trust) {
        Ok(Stored::Missing) => {}
        Ok(Stored::AlreadySr3) => report.already_sr3 += 1,
        Ok(Stored::Sr2 { .. }) => report.resealed += 1,
        Ok(Stored::Unreadable(why)) => report.unreadable.push((conv.to_string(), why)),
        Err(e) => report.failed.push((conv.to_string(), describe(&e))),
    }
}

fn reseal_one<R: TeamRemote>(remote: &R, space: &str, conv: &str, writer: &DeviceFile, trust: &Trust,
                             report: &mut ResealReport)
{
    // A look without a lease first: a record that is already SR3, or missing, needs no write.
    match remote.stored(space, conv) {
        Ok(Some(bytes)) if format_of(&bytes) == Some(Format::Sr2) => {}
        Ok(Some(bytes)) if format_of(&bytes) == Some(Format::Sr3) => { report.already_sr3 += 1; return; }
        Ok(Some(_)) => { report.unreadable.push((conv.to_string(), "it is not a signed record".into())); return; }
        Ok(None) => return,
        Err(e) => { report.failed.push((conv.to_string(), describe(&e))); return; }
    }
    let version = match remote.acquire(space, conv) {
        Ok(v) => v,
        Err(PushError::Held) => { report.busy.push(conv.to_string()); return; }
        Err(e) => { report.failed.push((conv.to_string(), describe(&e))); return; }
    };
    // Given back on every path below, so a failed write never leaves the conversation locked.
    let _lease = Release { remote, space, conv };
    // Read under the lease: a copy another machine wrote since the look above is the one re-sealed.
    let plain = match read_one(remote, space, conv, writer, trust) {
        Ok(Stored::Sr2 { plain }) => plain,
        Ok(Stored::AlreadySr3) => { report.already_sr3 += 1; return; }
        Ok(Stored::Missing) => return,
        Ok(Stored::Unreadable(why)) => { report.unreadable.push((conv.to_string(), why)); return; }
        Err(e) => { report.failed.push((conv.to_string(), describe(&e))); return; }
    };
    let sealed = match seal_for_devices(writer, trust, space, conv, version, &plain) {
        Ok(b) => b,
        Err(e) => { report.failed.push((conv.to_string(), format!("cannot seal: {e:?}"))); return; }
    };
    match remote.put(space, conv, version, &sealed) {
        Ok(()) => report.resealed += 1,
        Err(e) => report.failed.push((conv.to_string(), describe(&e))),
    }
}

/// Gives the lease back when dropped. A failed release is reported; the lease expires on its own.
struct Release<'a, R: TeamRemote> {
    remote: &'a R,
    space: &'a str,
    conv: &'a str,
}

impl<R: TeamRemote> Drop for Release<'_, R> {
    fn drop(&mut self) {
        if let Err(e) = self.remote.release(self.space, self.conv) {
            eprintln!("sesync: team lease for {} was not released ({e:?}); it expires on its own", self.conv);
        }
    }
}

fn describe(e: &PushError) -> String {
    match e {
        PushError::Held => "another machine holds it".into(),
        PushError::Unreachable => "the team server cannot be reached".into(),
        PushError::Refused(why) => why.clone(),
    }
}

/// The member-side run: this machine's credential for `space`, the list refreshed from the server (kept only if
/// it is newer, as the daemon does), and every conversation the team holds. `base_env` is SESYNC_TEAM_URL, used
/// for a credential written before the server was recorded.
pub fn run_for_team(config_dir: &Path, base_env: Option<&str>, space: &str, dry_run: bool) -> Result<String, String> {
    let cred = team_join::load(&team_join::credential_path(config_dir, space))?;
    let base = cred.server.clone().or_else(|| base_env.map(str::to_string))
        .ok_or("set SESYNC_TEAM_URL to the team server address")?;
    let pinned = team_join::trust_of(&cred)
        .ok_or("this machine has no pinned trust root for the team; join it again")?;
    let trust = fetch_and_verify(&base, &cred.token, &cred.machine, space, &pinned)?.unwrap_or(pinned);
    let _ = team_join::ratchet_list(config_dir, space, &trust);
    let writer = load_or_create(config_dir).map_err(|_| "this machine has no device key".to_string())?;
    let records = HttpRecords::new(&base, &cred.token, &cred.machine, space);
    let conversations: Vec<String> = records.list()?;
    let remote = HttpTeam { base: base.clone(), token: cred.token.clone(), machine: cred.machine.clone() };
    let report = reseal_team(&remote, space, &conversations, &writer, &trust, dry_run);
    Ok(render(space, &report))
}

/// The human text for a run: the counts, then each record that still needs attention, by conversation id.
pub fn render(space: &str, r: &ResealReport) -> String {
    let verb = if r.dry_run { "would re-seal" } else { "re-sealed" };
    let mut s = format!(
        "team '{space}': {} conversation(s); {} already SR3; {} {verb} as SR3; {} unreadable; {} busy; {} failed.\n",
        r.conversations, r.already_sr3, r.resealed, r.unreadable.len(), r.busy.len(), r.failed.len());
    for (conv, why) in &r.unreadable { s.push_str(&format!("  unreadable {conv}: {why}\n")); }
    for conv in &r.busy { s.push_str(&format!("  busy {conv}: run again later\n")); }
    for (conv, why) in &r.failed { s.push_str(&format!("  failed {conv}: {why}\n")); }
    if r.dry_run {
        s.push_str("Dry run: nothing was written.\n");
    } else if r.complete() {
        s.push_str("Every record of this team is SR3.\n");
    } else {
        s.push_str("Not every record is SR3 yet; run again once the records above are fixed or free.\n");
    }
    s
}
