//! Signed records. A record is the author's device key, the member-list version it was sealed under,
//! the sequence it was sealed at, the space and conversation it belongs to, and the sealed content.
//! The author's signature covers every byte except the signature itself, so moving a record to another
//! space or conversation, or changing its sequence, breaks it.
//!
//! Layout (integers big-endian), the same for both containers:
//!   "SR2" or "SR3" (3) || author (32, Ed25519 public key) || list_version (8) || sequence (8)
//!   || space_len (2) || space (utf8) || conv_len (2) || conversation (utf8)
//!   || sig (64) || content (rest)
//!
//! The two containers differ only in the magic and in how the content wraps the data key. SR3
//! (post-quantum, `kem_wrap`) is what every new record is sealed as. SR2 (classical, `session_keys`) is
//! read for a transition and never written again. A summary reader accepts SR3 only.
//!
//! The sequence is the conversation's lease version, which only increases, so a reader that has
//! seen sequence N for a conversation refuses anything older. A reader accepts a record only when
//! it is bound to the expected space and conversation, the author is listed in the reader's
//! current member list, the list version is not older than that list, the signature verifies, and
//! the sequence is not below the reader's floor.
//!
//! v1 records (author || version || sig || content) are refused with `UnsupportedFormat`. There is
//! no migration: no v1 record was ever stored in production.

use crate::membership::{Device, Verifier};

const SR2: &[u8; 3] = b"SR2";
const SR3: &[u8; 3] = b"SR3";
const AUTHOR_LEN: usize = 32;
const SIG_LEN: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub enum RecordError {
    Malformed,
    /// Not a v2 record (for example a v1 record). Refused, never converted.
    UnsupportedFormat,
    /// The record names a different space than the reader expects.
    WrongSpace,
    /// The record names a different conversation than the reader expects.
    WrongConversation,
    /// The author is not in the reader's current member list.
    UnknownAuthor,
    /// The record was sealed under a list older than the reader holds.
    StaleList { have: u64, got: u64 },
    /// The record's sequence is below the reader's floor for this conversation: an old record
    /// replayed to roll the session back.
    Rollback { have: u64, got: u64 },
    BadSignature,
    /// A machine summary sealed under the classical SR2 wrap. Refused: the machine re-pushes it as SR3.
    ClassicalSummary,
}

/// Which container a record is in, and so which wrap its content carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// The classical wrap. Read only, never written.
    Sr2,
    /// The post-quantum wrap. Every new record.
    Sr3,
}

/// What a reader expects a record to be: the space and conversation it was read from, and the
/// lowest sequence it will accept (the highest it has already seen, or 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub space: String,
    pub conversation: String,
    pub min_sequence: u64,
}

/// A record that passed every check: its content, and the sequence, list version and container it
/// was sealed under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub content: Vec<u8>,
    pub sequence: u64,
    pub list_version: u64,
    pub format: Format,
}

/// Which containers a check accepts: a session reader takes both, a summary reader SR3 only.
#[derive(Clone, Copy)]
enum Accept {
    Sessions,
    Summaries,
}

/// Build an SR3 record for `content`, the `kem_wrap` payload, written by `author` under list version
/// `list_version`, at `sequence`, for `space` and `conversation`. Session records and summaries alike.
pub fn seal_record(author: &Device, list_version: u64, sequence: u64, space: &str, conversation: &str,
                   content: &[u8]) -> Result<Vec<u8>, RecordError> {
    seal_as(SR3, author, list_version, sequence, space, conversation, content)
}

/// Build an SR2 record: the classical container, whose content is a `session_keys` payload. No writer uses it
/// any more; it exists so tests can build the records a transition still has to read.
pub fn seal_sr2_record(author: &Device, list_version: u64, sequence: u64, space: &str, conversation: &str,
                       content: &[u8]) -> Result<Vec<u8>, RecordError> {
    seal_as(SR2, author, list_version, sequence, space, conversation, content)
}

fn seal_as(magic: &[u8; 3], author: &Device, list_version: u64, sequence: u64, space: &str, conversation: &str,
           content: &[u8]) -> Result<Vec<u8>, RecordError> {
    let space_len = u16::try_from(space.len()).map_err(|_| RecordError::Malformed)?;
    let conv_len = u16::try_from(conversation.len()).map_err(|_| RecordError::Malformed)?;
    let mut out = Vec::with_capacity(SR3.len() + AUTHOR_LEN + 16 + 4 + space.len() + conversation.len()
        + SIG_LEN + content.len());
    out.extend_from_slice(magic);
    out.extend_from_slice(&author.public_key());
    out.extend_from_slice(&list_version.to_be_bytes());
    out.extend_from_slice(&sequence.to_be_bytes());
    out.extend_from_slice(&space_len.to_be_bytes());
    out.extend_from_slice(space.as_bytes());
    out.extend_from_slice(&conv_len.to_be_bytes());
    out.extend_from_slice(conversation.as_bytes());
    let sig_at = out.len();
    out.extend_from_slice(&[0u8; SIG_LEN]);
    out.extend_from_slice(content);
    let sig = author.sign(&signed_part(&out, sig_at));
    out[sig_at..sig_at + SIG_LEN].copy_from_slice(&sig);
    Ok(out)
}

/// The sequence a record claims, read without checking its signature. Only for numbering: the
/// server uses it to continue a conversation's lease versions after a restart. Never use it to
/// accept a record; `open_record` is the only check that does that.
pub fn sequence_of(rec: &[u8]) -> Option<u64> {
    parse_as(rec, Accept::Sessions).ok().map(|p| p.sequence)
}

/// Bytes from the start of a record that `sequence_in_head` and `format_of` need: the magic, the author, the list
/// version and the sequence.
pub const HEAD_LEN: usize = SR3.len() + AUTHOR_LEN + 8 + 8;

/// `sequence_of` for the first `HEAD_LEN` bytes of a record, so a listing reads no record in full. Numbering only.
pub fn sequence_in_head(head: &[u8]) -> Option<u64> {
    format_of(head)?;
    let sequence = head.get(HEAD_LEN - 8..HEAD_LEN)?;
    Some(u64::from_be_bytes(sequence.try_into().ok()?))
}

/// The container of a stored record, read from its magic alone, or None for an unknown one.
pub fn format_of(rec: &[u8]) -> Option<Format> {
    match rec.get(..SR3.len())? {
        m if m == SR2 => Some(Format::Sr2),
        m if m == SR3 => Some(Format::Sr3),
        _ => None,
    }
}

/// The bytes the signature covers: everything before the signature field, then everything after it.
fn signed_part(rec: &[u8], sig_at: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(rec.len().saturating_sub(SIG_LEN));
    v.extend_from_slice(&rec[..sig_at]);
    v.extend_from_slice(&rec[sig_at + SIG_LEN..]);
    v
}

/// Bounds-checked reader over the record header. Every read either succeeds in full or is Malformed.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], RecordError> {
        let end = self.at.checked_add(n).ok_or(RecordError::Malformed)?;
        let s = self.bytes.get(self.at..end).ok_or(RecordError::Malformed)?;
        self.at = end;
        Ok(s)
    }

    fn u16(&mut self) -> Result<u16, RecordError> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().map_err(|_| RecordError::Malformed)?))
    }

    fn u64(&mut self) -> Result<u64, RecordError> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().map_err(|_| RecordError::Malformed)?))
    }

    /// A u16 length, then that many bytes of UTF-8 text.
    fn text(&mut self) -> Result<String, RecordError> {
        let n = self.u16()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| RecordError::Malformed)
    }
}

/// A record's fields, split at their offsets. Nothing in it has been checked yet.
struct Parsed<'a> {
    format: Format,
    author: &'a [u8],
    list_version: u64,
    sequence: u64,
    space: String,
    conversation: String,
    sig_at: usize,
    sig: &'a [u8],
    content: &'a [u8],
}

/// Split a record's header. A summary reader that meets an SR2 record is told so: that record is the
/// classical wrap, refused by name rather than as an unknown format.
fn parse_as(rec: &[u8], accept: Accept) -> Result<Parsed<'_>, RecordError> {
    let format = match format_of(rec) {
        Some(Format::Sr3) => Format::Sr3,
        Some(Format::Sr2) => match accept {
            Accept::Sessions => Format::Sr2,
            Accept::Summaries => return Err(RecordError::ClassicalSummary),
        },
        None => return Err(RecordError::UnsupportedFormat),
    };
    let mut cur = Cursor { bytes: rec, at: SR3.len() };
    let author = cur.take(AUTHOR_LEN)?;
    let list_version = cur.u64()?;
    let sequence = cur.u64()?;
    let space = cur.text()?;
    let conversation = cur.text()?;
    let sig_at = cur.at;
    let sig = cur.take(SIG_LEN)?;
    Ok(Parsed { format, author, list_version, sequence, space, conversation, sig_at, sig, content: &rec[cur.at..] })
}

/// Check a record against the reader's list and the expected binding, and return its content with
/// its sequence. Accepts SR2 and SR3 (a session reader in transition). Checks run in this order:
/// format, parse, space, conversation, list version, author, signature, sequence floor.
pub fn open_record(verifier: &Verifier, expect: &Binding, rec: &[u8]) -> Result<Opened, RecordError> {
    open_as(verifier, expect, rec, Accept::Sessions)
}

/// `open_record` for a summary: SR3 only. An SR2 record is refused as `ClassicalSummary`.
pub fn open_summary_record(verifier: &Verifier, expect: &Binding, rec: &[u8]) -> Result<Opened, RecordError> {
    open_as(verifier, expect, rec, Accept::Summaries)
}

fn open_as(verifier: &Verifier, expect: &Binding, rec: &[u8], accept: Accept) -> Result<Opened, RecordError> {
    let p = parse_as(rec, accept)?;
    if p.space != expect.space {
        return Err(RecordError::WrongSpace);
    }
    if p.conversation != expect.conversation {
        return Err(RecordError::WrongConversation);
    }

    let (have, listed) = verifier.current_view().ok_or(RecordError::UnknownAuthor)?;
    if p.list_version < have {
        return Err(RecordError::StaleList { have, got: p.list_version });
    }
    if !listed.iter().any(|e| e.len() >= AUTHOR_LEN && &e[..AUTHOR_LEN] == p.author) {
        return Err(RecordError::UnknownAuthor);
    }
    if !Device::verify(p.author, &signed_part(rec, p.sig_at), p.sig) {
        return Err(RecordError::BadSignature);
    }
    if p.sequence < expect.min_sequence {
        return Err(RecordError::Rollback { have: expect.min_sequence, got: p.sequence });
    }
    Ok(Opened { content: p.content.to_vec(), sequence: p.sequence, list_version: p.list_version, format: p.format })
}

/// Who sealed a record, under which list version and at which sequence, proven by the record's own
/// signature. For a writer asking whether the record a server stores is still its own, which needs
/// no member list: the record may be sealed under a list this writer no longer holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorship {
    pub author: Vec<u8>,
    pub list_version: u64,
    pub sequence: u64,
}

/// Check a record's binding, its signature against the author it names, and its sequence floor,
/// but not its list: a valid signature proves who wrote it, not that its author is still a member.
/// Never use this to accept a record's content; `open_record` is the only check that does that.
pub fn authorship(expect: &Binding, rec: &[u8]) -> Result<Authorship, RecordError> {
    let p = parse_as(rec, Accept::Sessions)?;
    if p.space != expect.space {
        return Err(RecordError::WrongSpace);
    }
    if p.conversation != expect.conversation {
        return Err(RecordError::WrongConversation);
    }
    if !Device::verify(p.author, &signed_part(rec, p.sig_at), p.sig) {
        return Err(RecordError::BadSignature);
    }
    if p.sequence < expect.min_sequence {
        return Err(RecordError::Rollback { have: expect.min_sequence, got: p.sequence });
    }
    Ok(Authorship { author: p.author.to_vec(), list_version: p.list_version, sequence: p.sequence })
}

/// The checks of `open_record` for a record `me` signed, without the member list: the record must be
/// bound to `expect`, carry `me`'s own signature, and be at or above the floor. Its content is then
/// this writer's own text, sealed under a list it may no longer hold. Any other author is refused,
/// so this never accepts another member's content; use `open_record` for that.
pub fn open_own(expect: &Binding, me: &[u8], rec: &[u8]) -> Result<Opened, RecordError> {
    open_own_as(expect, me, rec, Accept::Sessions)
}

/// `open_own` for an SR3 summary the writer sealed itself.
pub fn open_own_summary(expect: &Binding, me: &[u8], rec: &[u8]) -> Result<Opened, RecordError> {
    open_own_as(expect, me, rec, Accept::Summaries)
}

fn open_own_as(expect: &Binding, me: &[u8], rec: &[u8], accept: Accept) -> Result<Opened, RecordError> {
    let p = parse_as(rec, accept)?;
    if p.space != expect.space {
        return Err(RecordError::WrongSpace);
    }
    if p.conversation != expect.conversation {
        return Err(RecordError::WrongConversation);
    }
    if p.author != me {
        return Err(RecordError::UnknownAuthor);
    }
    if !Device::verify(p.author, &signed_part(rec, p.sig_at), p.sig) {
        return Err(RecordError::BadSignature);
    }
    if p.sequence < expect.min_sequence {
        return Err(RecordError::Rollback { have: expect.min_sequence, got: p.sequence });
    }
    Ok(Opened { content: p.content.to_vec(), sequence: p.sequence, list_version: p.list_version, format: p.format })
}
