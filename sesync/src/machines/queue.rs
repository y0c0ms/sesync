//! `sesync machine prompt <machine> <text>`: queue a prompt for another machine of the team through the service's
//! mailbox (design §3.3, §6.2). The machine's check picks it up within one check interval and types it into the
//! conversation's pane through its turn rule; the outcome comes back in that machine's next summary, which
//! `--wait` reads.
//!
//! The target is a conversation the machine's summary shows open: the only one when there is one, otherwise the
//! one named with `--conversation`. Before anything is sealed, the machine's mailbox key must verify under its
//! device key in the team's signed list, so a service that swapped the key cannot receive the prompt.

use crate::bridge::summary::{Summary, SessionRow};
use crate::bridge::v3seal::{self, Ephemeral, Prompt, Recipient, Target};
use crate::device_keys::DeviceFile;
use crate::machines::registry::{Registry, TeamConfig};
use crate::sealed::{self, Trust};
use crate::team_join;
use ring::signature::{Ed25519KeyPair, UnparsedPublicKey, ED25519};
use sesync_protocol::mailbox::{key_message, MAIL_MAX_ENVELOPE};
use sesync_protocol::registry::MachineRow;
use sesync_team::membership::{entry_box, entry_kem};
use sesync_team::signed_records::Binding;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a queued prompt stays valid for the machine to act on it: an hour.
const PROMPT_LIFETIME: u64 = 3600;
/// How long `--wait` looks when it is given without a number.
const DEFAULT_WAIT: Duration = Duration::from_secs(600);
/// How often `--wait` reads the summary again.
const WAIT_EVERY: Duration = Duration::from_secs(5);

/// The operands and flags of `sesync machine prompt <machine> <text>`.
#[derive(Debug, PartialEq, Eq)]
pub struct QueueArgs {
    pub text: String,
    pub conversation: Option<String>,
    pub wait: Option<Duration>,
}

/// Whether the words after `prompt <machine>` are the queue form: exactly one operand, the text. The older
/// form names a conversation as well (`<machine> <conversation> <text>`) and keeps the phone's path.
pub fn is_queue_form(rest: &[&str]) -> bool {
    let mut operands = 0;
    let mut takes_value = false;
    for word in rest {
        if takes_value {
            takes_value = false;
        } else if *word == "--conversation" {
            takes_value = true;
        } else if !word.starts_with("--") {
            operands += 1;
        }
    }
    operands == 1
}

/// Parse the queue form's words. The text is the one operand; flags are `--conversation ID`, `--wait` and
/// `--wait=SECONDS`.
pub fn parse_queue(rest: &[&str]) -> Result<QueueArgs, String> {
    let mut text = None;
    let mut conversation = None;
    let mut wait = None;
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        match *word {
            "--conversation" => {
                let id = words.next().ok_or("--conversation takes a conversation id or title")?;
                conversation = Some(id.to_string());
            }
            "--wait" => wait = Some(DEFAULT_WAIT),
            other if other.starts_with("--wait=") => {
                let seconds: u64 = other["--wait=".len()..].parse().ok().filter(|n| *n > 0)
                    .ok_or("--wait takes a number of seconds above 0")?;
                wait = Some(Duration::from_secs(seconds));
            }
            other if other.starts_with("--") => return Err(format!("unknown flag {other}")),
            other => {
                if text.replace(other.to_string()).is_some() {
                    return Err("one prompt text, in quotes".into());
                }
            }
        }
    }
    let text = text.ok_or("the prompt text is missing")?;
    if text.trim().is_empty() {
        return Err("the prompt is empty".into());
    }
    Ok(QueueArgs { text, conversation, wait })
}

/// What the queue command needs from this machine's team: the service, this device, and the trust root.
struct Team {
    registry: Registry,
    device: DeviceFile,
    trust: Trust,
    space: String,
    own_machine: String,
}

impl Team {
    /// The team this machine queues into: the one its bridge settings name, else the one team joined here, on the
    /// server that join recorded (`SESYNC_TEAM_URL` for a credential older than that record).
    fn load(config_dir: &Path) -> Result<Team, String> {
        let settings = crate::bridge::settings::load(&config_dir.join("bridge"))?;
        let cfg = match TeamConfig::from_settings(config_dir, &settings)? {
            Some(cfg) => cfg,
            None => {
                let cards = team_join::team_cards(config_dir);
                let card = match cards.as_slice() {
                    [only] => only,
                    [] => return Err("this machine has no team: join one with `sesync team join`".into()),
                    _ => return Err("this machine is in several teams; name one with machine.team.space in the bridge settings".into()),
                };
                let url = if card.server.is_empty() {
                    std::env::var("SESYNC_TEAM_URL").map_err(|_| "no server recorded for this team; set SESYNC_TEAM_URL".to_string())?
                } else {
                    card.server.clone()
                };
                TeamConfig { url, credential: team_join::credential_path(config_dir, &card.space) }
            }
        };
        let registry = Registry::new(&cfg).map_err(|e| e.describe())?;
        let credential = team_join::load(&cfg.credential)?;
        let trust = team_join::trust_of(&credential)
            .ok_or("this machine's join is waiting for the admin, so it has no trust root yet")?;
        let device = crate::device_keys::load_or_create(config_dir)
            .map_err(|e| format!("cannot read this machine's device key: {e}"))?;
        Ok(Team {
            space: registry.space().to_string(),
            own_machine: settings.machine_name(),
            registry,
            device,
            trust,
        })
    }

    /// The machine's summary, opened: sealed to the team's devices, so this machine can read it.
    fn summary(&self, machine: &str) -> Result<Option<Summary>, String> {
        let Some((_, sealed_bytes)) = self.registry.summary(machine).map_err(|e| e.describe())? else {
            return Ok(None);
        };
        let binding = Binding {
            space: self.space.clone(),
            conversation: format!("machine:{machine}"),
            min_sequence: 0,
        };
        let opened = sealed::open_summary_for_device(&self.device, &self.trust, &binding, &sealed_bytes)
            .map_err(|e| format!("the summary of {machine} does not open: {e:?}"))?;
        crate::bridge::push::parse(&opened.content).map(Some)
    }
}

/// Queue the prompt. Returns the line the command prints.
pub fn queue(config_dir: &Path, machine: &str, args: &QueueArgs) -> Result<String, String> {
    let team = Team::load(config_dir)?;
    let row = team.registry.list().map_err(|e| e.describe())?
        .into_iter().find(|r| r.machine == machine)
        .ok_or_else(|| format!("no machine named {machine} in team {}", team.space))?;
    verify_mailbox_key(&team.trust, &team.space, &row)?;
    let summary = team.summary(machine)?
        .ok_or_else(|| format!("{machine} has pushed no summary yet, so its conversations are not known"))?;
    let session = target_session(&summary, machine, args.conversation.as_deref())?;

    let id = uuid_v4()?;
    let now = now();
    let prompt = Prompt {
        v: v3seal::VERSION,
        kind: "prompt".into(),
        id: id.clone(),
        space: team.space.clone(),
        machine: machine.to_string(),
        viewer: team.own_machine.clone(),
        signer: Vec::new(),
        created: now,
        expires: now + PROMPT_LIFETIME,
        target: Target::Conversation(session.id.clone()),
        text: args.text.clone(),
        enter: true,
        sig: Vec::new(),
    };
    let recipient = Recipient {
        x25519: crypto_box::PublicKey::from_slice(&row.box_pub).map_err(|_| "the machine's box key is malformed")?,
        kem: row.kem_pub.clone(),
    };
    let signer = Ed25519KeyPair::from_pkcs8(team.device.signing_pkcs8())
        .map_err(|_| "this machine's device key is damaged".to_string())?;
    let envelope = v3seal::seal(&recipient, &signer, &prompt, &Ephemeral::random()?, MAIL_MAX_ENVELOPE)?;
    let queued = team.registry.put_mail(machine, &id, &envelope).map_err(|e| e.describe())?;

    let mut line = if queued.duplicate {
        format!("{machine} already has this prompt queued (seq {})", queued.seq)
    } else {
        format!("queued for {machine} (seq {}): it types into \"{}\" within one check interval",
            queued.seq, session.title)
    };
    if let Some(wait) = args.wait {
        match wait_for_outcome(&team, machine, &id, wait)? {
            Some(outcome) => line.push_str(&format!("\n{machine} finished it: {outcome}")),
            None => line.push_str(&format!(
                "\nno outcome after {}s; the summary carries it when {machine} finishes the prompt",
                wait.as_secs())),
        }
    }
    Ok(line)
}

/// The mailbox key must verify under the device key the signed list binds to the machine's box key: the
/// service cannot have substituted it.
fn verify_mailbox_key(trust: &Trust, space: &str, row: &MachineRow) -> Result<(), String> {
    let verifier = trust.verifier().map_err(|e| format!("the team list does not verify: {e:?}"))?;
    let (_, entries) = verifier.current_view().ok_or("the team has no list yet")?;
    let entry = entries.iter()
        .find(|e| entry_box(e) == Some(&row.box_pub[..]))
        .ok_or_else(|| format!("{} is not in the team's signed list; refusing to seal to it", row.machine))?;
    let listed_kem = entry_kem(entry).ok_or_else(|| format!(
        "{} has no KEM key in the team's signed list yet; the admin signs the keys in (sesync team sign-keys)", row.machine))?;
    if row.kem_pub.is_empty() || row.kem_sig.is_empty() {
        return Err(format!("{} has no mailbox key yet; it publishes one when its bridge serves", row.machine));
    }
    if row.kem_pub != listed_kem {
        return Err(format!("the mailbox key of {} is not the one the signed list holds; refusing to seal to it", row.machine));
    }
    UnparsedPublicKey::new(&ED25519, &entry[..32])
        .verify(&key_message(space, &row.machine, &row.kem_pub), &row.kem_sig)
        .map_err(|_| format!("the mailbox key of {} does not verify under its device key; refusing to seal to it",
            row.machine))
}

/// The conversation the prompt goes to: the named one, or the only one open.
fn target_session<'a>(summary: &'a Summary, machine: &str, wanted: Option<&str>) -> Result<&'a SessionRow, String> {
    let open: Vec<&SessionRow> = summary.sessions.iter().filter(|s| s.open).collect();
    match wanted {
        Some(query) => {
            let matches: Vec<&SessionRow> = summary.sessions.iter()
                .filter(|s| s.id == query || s.title.eq_ignore_ascii_case(query))
                .collect();
            match matches.as_slice() {
                [only] if only.open => Ok(*only),
                [only] => Err(format!("\"{}\" is not open on {machine}; open it there first", only.title)),
                [] => Err(format!("no conversation matches {query:?} on {machine}")),
                _ => Err(format!("{query:?} matches more than one conversation on {machine}; use its id")),
            }
        }
        None => match open.as_slice() {
            [only] => Ok(*only),
            [] => Err(format!("no conversation is open on {machine}; open one there, then queue again")),
            many => Err(format!(
                "{} conversations are open on {machine}; name one with --conversation: {}",
                many.len(), many.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "))),
        },
    }
}

/// Poll the machine's summary until it names the prompt's outcome, or the time runs out.
fn wait_for_outcome(team: &Team, machine: &str, id: &str, wait: Duration) -> Result<Option<String>, String> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(summary) = team.summary(machine)? {
            if let Some(ack) = summary.acks.iter().find(|a| a.id == id) {
                return Ok(Some(ack.outcome.clone()));
            }
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(WAIT_EVERY);
    }
}

/// A random version 4 UUID in lower-case text form, the prompt's id and its queue key.
fn uuid_v4() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| "no system randomness for a prompt id".to_string())?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_form_is_one_operand_and_the_older_form_keeps_two() {
        assert!(is_queue_form(&["run the tests"]));
        assert!(is_queue_form(&["run the tests", "--wait=30"]));
        assert!(is_queue_form(&["--conversation", "conv-1", "run the tests"]));
        assert!(!is_queue_form(&["conv-1", "run the tests"]), "the phone's form names a conversation");
        assert!(!is_queue_form(&["conv-1", "run the tests", "--open"]));
    }

    #[test]
    fn the_flags_parse_and_a_bad_one_is_named() {
        let args = parse_queue(&["--conversation", "conv-1", "run the tests", "--wait=45"]).unwrap();
        assert_eq!(args, QueueArgs {
            text: "run the tests".into(),
            conversation: Some("conv-1".into()),
            wait: Some(Duration::from_secs(45)),
        });
        assert!(parse_queue(&["x", "--wait=0"]).is_err());
        assert!(parse_queue(&["x", "--nope"]).unwrap_err().contains("--nope"));
        assert!(parse_queue(&["   "]).is_err(), "an empty prompt is refused");
        assert!(parse_queue(&["a", "b"]).is_err(), "one text only");
    }

    #[test]
    fn a_prompt_id_is_a_version_four_uuid() {
        let id = uuid_v4().unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
    }
}
