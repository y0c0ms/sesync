//! Phone dictation (`speech.*`). The app's mic records 16 kHz mono PCM and streams it to this bridge as
//! `speech.dictation.chunk` calls. `finish` wraps the recording as a WAV and posts it to the local whisper
//! server (llama-swap's OpenAI-compatible transcription route), the one `~/.local/bin/dictate-toggle.sh`
//! uses. The transcript comes back with the `[TRANSCRIBED] ` marker the script pastes, and the app inserts it
//! into the composer. Nothing is sent from here.
//!
//! One dictation is held at a time. Its audio stays in memory and is dropped on finish, on cancel, or when
//! the connection that started it closes. Client side: mobile/src/hooks/use-mobile-dictation.ts.

use std::io::ErrorKind as IoKind;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use parking_lot::Mutex;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Value};

use super::rpc::Failure;

/// The rate the app records at (`MOBILE_DICTATION_PCM_SAMPLE_RATE`).
pub const SAMPLE_RATE: u32 = 16_000;
const BYTES_PER_SAMPLE: usize = 2;
/// The longest chunk the app sends: five seconds of PCM (`MAX_DICTATION_AUDIO_CHUNK_BYTES`).
const MAX_CHUNK_BYTES: usize = 5 * SAMPLE_RATE as usize * BYTES_PER_SAMPLE;
/// The longest base64 text of one chunk (`MAX_DICTATION_AUDIO_CHUNK_BASE64_LENGTH`).
const MAX_CHUNK_BASE64_CHARS: usize = MAX_CHUNK_BYTES.div_ceil(3) * 4;
/// The longest recording the bridge holds: five minutes of PCM, about 9.6 MB.
const MAX_AUDIO_BYTES: usize = 5 * 60 * SAMPLE_RATE as usize * BYTES_PER_SAMPLE;
/// How long the whisper server may take, as the desktop script's `curl -m 60`.
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(60);
/// The model and language asked for unless set otherwise. There is no default server: dictation is off until one is set.
const DEFAULT_MODEL: &str = "whisper-gpu";
const DEFAULT_LANGUAGE: &str = "auto";
/// The marker the desktop script puts before every transcript, so the agent knows it was dictated.
pub const TRANSCRIBED_PREFIX: &str = "[TRANSCRIBED] ";

/// The quietest a voice at arm's length gets, in dBFS. A quiet room is about -80; a microphone that is switched off gives
/// zeros. Below this the recogniser is not asked: it would write "Thank you." The app uses the same number.
const AUDIBLE_DB: f64 = -66.0;
/// A stock phrase from a recording that never gets louder than this was not said.
const SPOKEN_DB: f64 = -45.0;
/// How sure the recogniser is of a stock phrase it made up: 0.24 for "Thank you." from three seconds of zeros.
const SURE: f64 = 0.5;

/// Whole transcripts a recogniser writes for silence or noise, in lower case without accents or punctuation.
const STOCK: [&str; 13] = [
    "thank you",
    "thanks",
    "thanks for watching",
    "thank you for watching",
    "you",
    "bye",
    "obrigado",
    "obrigada",
    "legendas pela comunidade amara org",
    "legendas pela comunidade das amara org",
    "subtitles by the amara org community",
    "e ai",
    "tchau",
];

/// How loud a recording is, in dBFS: 0 is the loudest possible, -100 nothing. This and the length are all that is logged.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Loudness {
    /// The loudest tenth of a second.
    loudest: f64,
    average: f64,
}

fn decibels(samples: &[u8]) -> f64 {
    let count = samples.len() / BYTES_PER_SAMPLE;
    let energy: f64 = samples.chunks_exact(BYTES_PER_SAMPLE).map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])).powi(2)).sum();
    let rms = (energy / count.max(1) as f64).sqrt() / 32_768.0;
    20.0 * rms.max(1e-5).log10()
}

fn loudness(pcm: &[u8]) -> Loudness {
    let tenth = SAMPLE_RATE as usize / 10 * BYTES_PER_SAMPLE;
    Loudness { loudest: pcm.chunks(tenth).map(decibels).fold(-100.0, f64::max), average: decibels(pcm) }
}

/// Whether the recogniser made this up: nothing in it, or a stock phrase that is too quiet or too unsure to have been said.
fn invented(heard: &Transcript, loud: Loudness) -> bool {
    let plain = plain_words(&heard.text);
    plain.is_empty() || STOCK.contains(&plain.as_str()) && (loud.loudest < SPOKEN_DB || heard.sure.is_some_and(|p| p < SURE))
}

/// The words alone: "[BLANK_AUDIO]" and "(music)" are none, "E aí?" is "e ai".
fn plain_words(text: &str) -> String {
    let mut out = String::new();
    let mut note = None;
    for c in text.to_lowercase().chars() {
        match (note, c) {
            (Some(end), c) if c == end => note = None,
            (Some(_), _) => {}
            (None, '[') => note = Some(']'),
            (None, '(') => note = Some(')'),
            (None, '*') => note = Some('*'),
            (None, '\'' | '’') => {}
            (None, 'á' | 'à' | 'â' | 'ã') => out.push('a'),
            (None, 'é' | 'ê') => out.push('e'),
            (None, 'í') => out.push('i'),
            (None, 'ó' | 'ô' | 'õ') => out.push('o'),
            (None, 'ú') => out.push('u'),
            (None, 'ç') => out.push('c'),
            (None, c) if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where transcription goes and which model answers.
#[derive(Clone, Debug)]
pub struct Whisper {
    pub url: String,
    pub model: String,
    pub language: String,
    pub timeout: Duration,
    /// Asked once when `url` does not answer (busy, stopped, or its model cannot load). Empty: none.
    pub fallback_url: String,
    /// Names the recogniser would otherwise mishear, given to it as the text before the recording. Empty: none.
    pub prompt: String,
}

/// What a recording says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    pub text: String,
    /// The language heard, as an ISO code when the server names it: `en`, `pt`.
    pub language: Option<String>,
    /// How sure the server is of its least sure word, 0 to 1, when it says.
    pub sure: Option<f64>,
    /// How long the server took.
    pub took: Duration,
    /// Whether the fallback server answered.
    pub fallback: bool,
}

impl Whisper {
    /// `SESYNC_WHISPER_URL`, `SESYNC_WHISPER_MODEL` and `SESYNC_WHISPER_LANGUAGE`. No URL means dictation is off.
    pub fn from_env() -> Whisper {
        Whisper::configured(&super::settings::Settings::default())
    }

    /// The environment first, then the bridge settings file, then the defaults. An empty URL means dictation is off.
    pub fn configured(saved: &super::settings::Settings) -> Whisper {
        let var = |name: &str, saved: &Option<String>, default: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| saved.clone())
                .unwrap_or_else(|| default.to_string())
        };
        Whisper {
            url: var("SESYNC_WHISPER_URL", &saved.whisper_url, ""),
            model: var("SESYNC_WHISPER_MODEL", &saved.whisper_model, DEFAULT_MODEL),
            language: var("SESYNC_WHISPER_LANGUAGE", &saved.whisper_language, DEFAULT_LANGUAGE),
            timeout: TRANSCRIBE_TIMEOUT,
            fallback_url: var("SESYNC_WHISPER_FALLBACK_URL", &saved.whisper_fallback_url, ""),
            prompt: var("SESYNC_WHISPER_PROMPT", &saved.whisper_prompt, ""),
        }
    }
}

/// The dictation in progress, shared by every connection through `Ctx`.
#[derive(Clone)]
pub struct Dictation {
    session: Arc<Mutex<Option<Session>>>,
    whisper: Arc<Whisper>,
}

/// The dictation in progress: its id, the connection that started it, and the PCM received so far.
struct Session {
    id: String,
    conn: u64,
    audio: Vec<u8>,
}

impl Dictation {
    pub fn new(whisper: Whisper) -> Dictation {
        Dictation { session: Arc::new(Mutex::new(None)), whisper: Arc::new(whisper) }
    }

    /// `speech.models.list`: the one model, always ready. An unreachable server surfaces at `finish`.
    pub fn models(&self) -> Value {
        if self.whisper.url.is_empty() {
            return json!({ "enabled": false, "selectedModelId": null, "dictationMode": "toggle", "models": [] });
        }
        json!({
            "enabled": true,
            "selectedModelId": self.whisper.model,
            "dictationMode": "toggle",
            "models": [{
                "id": self.whisper.model,
                "label": self.whisper.model,
                "provider": "local",
                "status": "ready",
                "sizeBytes": null,
                "progress": null,
            }],
        })
    }

    /// `speech.dictation.start`: `{dictationId, modelId?}`. A dictation this connection already holds is
    /// refused. One held by another connection is replaced, since the phone that is speaking now is the one
    /// the operator is using, and the other's connection may be half-open.
    pub fn start(&self, params: &Value, conn: u64) -> Result<Value, Failure> {
        let id = dictation_id(params)?;
        if self.whisper.url.is_empty() {
            return Err(("dictation_unavailable", "dictation is off on this computer: set SESYNC_WHISPER_URL or whisperUrl in the bridge settings".into()));
        }
        if let Some(model) = params["modelId"].as_str() {
            if model != self.whisper.model {
                return Err(bad(&format!("Dictation model {model} is not available on this computer")));
            }
        }
        let mut session = self.session.lock();
        if session.as_ref().is_some_and(|s| s.conn == conn) {
            return Err(("dictation_already_active", "a dictation is already in progress".into()));
        }
        *session = Some(Session { id: id.clone(), conn, audio: Vec::new() });
        Ok(json!({ "dictationId": id, "modelId": self.whisper.model }))
    }

    /// `speech.dictation.chunk`: `{dictationId, audioBase64, sampleRate}`, one chunk of PCM s16le.
    pub fn chunk(&self, params: &Value, conn: u64) -> Result<Value, Failure> {
        let id = dictation_id(params)?;
        if params["sampleRate"].as_f64() != Some(f64::from(SAMPLE_RATE)) {
            return Err(bad("Dictation audio must be 16 kHz"));
        }
        let text = params["audioBase64"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| bad("Missing audio chunk"))?;
        // Bound the text before decoding it, so an oversize chunk never reaches an allocation.
        if text.len() > MAX_CHUNK_BASE64_CHARS {
            return Err(bad("Dictation audio chunk is longer than 5 seconds"));
        }
        let pcm = STANDARD.decode(text).map_err(|_| bad("Dictation audio chunk must be base64"))?;
        if pcm.len() % BYTES_PER_SAMPLE != 0 {
            return Err(bad("Dictation audio must be 16-bit samples"));
        }
        let mut guard = self.session.lock();
        check_owner(guard.as_ref(), &id, conn)?;
        let session = guard.as_mut().expect("checked above");
        if session.audio.len() + pcm.len() > MAX_AUDIO_BYTES {
            return Err(bad("Dictation is longer than 5 minutes"));
        }
        session.audio.extend_from_slice(&pcm);
        Ok(json!({ "dictationId": id }))
    }

    /// `speech.dictation.finish`: `{dictationId, text}`. `text` is `[TRANSCRIBED] …`, or empty when nothing was
    /// heard: a silent recording, which the whisper server is not asked about, or a phrase it made up. The session is taken before the request, so nothing holds the lock while
    /// whisper works.
    pub fn finish(&self, params: &Value, conn: u64) -> Result<Value, Failure> {
        let id = dictation_id(params)?;
        let session = {
            let mut guard = self.session.lock();
            check_owner(guard.as_ref(), &id, conn)?;
            guard.take()
        };
        let Some(session) = session.filter(|s| !s.audio.is_empty()) else {
            return Err(bad("No audio captured"));
        };
        let audio = &session.audio;
        let loud = loudness(audio);
        let heard = if loud.loudest < AUDIBLE_DB { Ok(None) } else { hear(&self.whisper, &wav(audio)).map(Some) };
        let (text, outcome) = match &heard {
            Ok(None) => (String::new(), "silent, not transcribed"),
            Ok(Some(heard)) if invented(heard, loud) => (String::new(), "nothing heard"),
            Ok(Some(heard)) => (format!("{TRANSCRIBED_PREFIX}{}", heard.text), "transcribed"),
            Err(_) => (String::new(), "the speech server failed"),
        };
        eprintln!(
            "bridge: dictation: {:.1} s, loudest {:.0} dB, average {:.0} dB: {outcome}",
            audio.len() as f64 / (f64::from(SAMPLE_RATE) * BYTES_PER_SAMPLE as f64),
            loud.loudest,
            loud.average
        );
        if let Err(failure) = heard {
            // The recording stays, for another `finish`, unless a newer one started meanwhile.
            self.session.lock().get_or_insert(session);
            return Err(failure);
        }
        Ok(json!({ "dictationId": id, "text": text }))
    }

    /// `speech.dictation.cancel`: `{dictationId}`. Only the connection that started the dictation can cancel
    /// it. Any other call is a successful no-op, as the desktop runtime answers it.
    pub fn cancel(&self, params: &Value, conn: u64) -> Result<Value, Failure> {
        let id = dictation_id(params)?;
        let mut guard = self.session.lock();
        if guard.as_ref().is_some_and(|s| s.id == id && s.conn == conn) {
            *guard = None;
        }
        Ok(json!({ "dictationId": id }))
    }

    /// Drops the dictation a closed connection started, with its audio.
    pub fn cancel_connection(&self, conn: u64) {
        let mut guard = self.session.lock();
        if guard.as_ref().is_some_and(|s| s.conn == conn) {
            *guard = None;
        }
    }
}

fn bad(message: &str) -> Failure {
    ("bad_request", message.to_string())
}

fn unavailable(message: String) -> Failure {
    ("unavailable", message)
}

fn dictation_id(params: &Value) -> Result<String, Failure> {
    params["dictationId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .ok_or_else(|| bad("Missing dictation ID"))
}

/// Refuses unless `conn` holds the dictation named `id`.
fn check_owner(session: Option<&Session>, id: &str, conn: u64) -> Result<(), Failure> {
    match session {
        Some(s) if s.id == id && s.conn == conn => Ok(()),
        Some(s) if s.id == id => Err(("dictation_owner_mismatch", "this dictation belongs to another phone".into())),
        _ => Err(("dictation_stream_not_started", "no dictation is in progress with that id".into())),
    }
}

/// A 16 kHz mono 16-bit PCM WAV around `pcm`.
pub(super) fn wav(pcm: &[u8]) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let byte_rate = SAMPLE_RATE * BYTES_PER_SAMPLE as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(BYTES_PER_SAMPLE as u16).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// The transcript of `wav`, from the whisper server or, when that one does not answer, from its fallback.
pub(super) fn hear(whisper: &Whisper, wav: &[u8]) -> Result<Transcript, Failure> {
    let started = Instant::now();
    let (reply, fallback) = match transcribe(whisper, &whisper.url, wav) {
        Err(first) if !whisper.fallback_url.is_empty() => {
            eprintln!("bridge: speech: {}; asking the fallback server", first.1);
            (transcribe(whisper, &whisper.fallback_url, wav).map_err(|_| first)?, true)
        }
        reply => (reply?, false),
    };
    Ok(Transcript { took: started.elapsed(), fallback, ..reply })
}

/// whisper.cpp names the language in English (`portuguese`), OpenAI's route by its code.
fn language_code(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "english" => "en".into(),
        "portuguese" => "pt".into(),
        other => other.into(),
    }
}

/// POST the WAV as the desktop script does (`file`, `temperature`, `model`, `language`, `prompt`,
/// `response_format`) and return the transcript, its segments joined into one line.
fn transcribe(whisper: &Whisper, url: &str, wav: &[u8]) -> Result<Transcript, Failure> {
    let boundary = boundary();
    let body = multipart(&boundary, wav, whisper);
    let agent = crate::http_agent::agent(whisper.timeout);
    let reply = agent
        .post(url)
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(&body);
    let response = match reply {
        Ok(response) => response,
        Err(ureq::Error::Status(code, _)) => {
            return Err(unavailable(format!("the speech server answered HTTP {code}; it may be busy")))
        }
        Err(ureq::Error::Transport(transport)) if timed_out(&transport) => {
            return Err(unavailable(format!(
                "transcription timed out after {} s; the GPU may be busy with another model",
                whisper.timeout.as_secs()
            )))
        }
        Err(ureq::Error::Transport(transport)) => {
            return Err(unavailable(format!("the speech server is unreachable: {transport}")))
        }
    };
    let text = response
        .into_string()
        .map_err(|e| unavailable(format!("the speech server's reply could not be read: {e}")))?;
    let reply: Value = serde_json::from_str(&text)
        .map_err(|_| unavailable("the speech server's reply is not JSON".into()))?;
    let transcript = reply["text"]
        .as_str()
        .ok_or_else(|| unavailable("the speech server's reply has no text".into()))?;
    Ok(Transcript {
        text: transcript.split_whitespace().collect::<Vec<_>>().join(" "),
        language: reply["language"].as_str().filter(|l| !l.is_empty()).map(language_code),
        sure: least_sure(&reply),
        ..Transcript::default()
    })
}

/// The lowest word probability of a `verbose_json` reply. The segment's own numbers do not help: for zeros whisper.cpp
/// answers a no-speech probability of 0.
fn least_sure(reply: &Value) -> Option<f64> {
    let segments = reply["segments"].as_array()?;
    segments.iter().filter_map(|s| s["words"].as_array()).flatten().filter_map(|w| w["probability"].as_f64()).reduce(f64::min)
}

fn multipart(boundary: &str, wav: &[u8], whisper: &Whisper) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictate.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(b"\r\n");
    let fields = [
        ("temperature", "0.0"),
        ("model", whisper.model.as_str()),
        ("language", whisper.language.as_str()),
        ("response_format", "verbose_json"),
        ("prompt", whisper.prompt.as_str()),
    ];
    for (name, value) in fields.into_iter().filter(|(_, value)| !value.is_empty()) {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn boundary() -> String {
    let mut random = [0u8; 12];
    SystemRandom::new().fill(&mut random).expect("the system random source is available");
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    format!("sesync{hex}")
}

/// A read that gave up at the deadline, as opposed to a refused or reset connection.
fn timed_out(transport: &ureq::Transport) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(transport);
    while let Some(error) = source {
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            return matches!(io.kind(), IoKind::TimedOut | IoKind::WouldBlock);
        }
        source = error.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    /// The fake whisper server's answer: status, JSON body, and how long it waits before answering.
    #[derive(Clone)]
    struct Reply {
        status: u16,
        body: &'static str,
        delay: Duration,
    }

    /// A one-request-at-a-time HTTP server standing in for whisper. It records every request body.
    struct Fake {
        url: String,
        bodies: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    fn fake(reply: Reply) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/audio/transcriptions", listener.local_addr().unwrap());
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&bodies);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let body = read_request(&mut stream);
                seen.lock().push(body);
                std::thread::sleep(reply.delay);
                let head = format!(
                    "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.status,
                    reply.body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(reply.body.as_bytes());
            }
        });
        Fake { url, bodies }
    }

    fn read_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
        let mut data = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                return data;
            }
            data.extend_from_slice(&buf[..n]);
            if let Some(head_end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&data[..head_end]).to_lowercase();
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                    .unwrap_or(0);
                if data.len() >= head_end + 4 + length {
                    return data;
                }
            }
        }
    }

    fn whisper_at(url: &str, timeout: Duration) -> Whisper {
        Whisper { url: url.into(), model: "whisper-gpu".into(), language: "auto".into(), timeout, fallback_url: String::new(), prompt: String::new() }
    }

    fn dictation_with(url: &str) -> Dictation {
        Dictation::new(whisper_at(url, Duration::from_secs(5)))
    }

    /// Sample audio for the fake server, which never listens to it: a sawtooth `samples` long, as loud as a voice.
    fn pcm(samples: usize) -> Vec<u8> {
        sawtooth(samples, 100)
    }

    fn sawtooth(samples: usize, step: i16) -> Vec<u8> {
        (0..samples).flat_map(|i| (((i % 64) as i16 - 32) * step).to_le_bytes()).collect()
    }

    fn dictate(d: &Dictation, audio: &[u8]) -> String {
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", audio), 1).unwrap();
        d.finish(&json!({ "dictationId": "d1" }), 1).unwrap()["text"].as_str().unwrap().to_string()
    }

    fn chunk_params(id: &str, bytes: &[u8]) -> Value {
        json!({ "dictationId": id, "audioBase64": STANDARD.encode(bytes), "sampleRate": 16000 })
    }

    fn start_params(id: &str) -> Value {
        json!({ "dictationId": id })
    }

    fn dead_url() -> String {
        // Bind and drop, so the port refuses connections.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        format!("http://127.0.0.1:{port}/v1/audio/transcriptions")
    }

    fn ok_text(text: &'static str) -> Reply {
        Reply { status: 200, body: text, delay: Duration::ZERO }
    }

    #[test]
    fn wav_header_describes_16k_mono_pcm16() {
        let out = wav(&[1, 2, 3, 4]);
        assert_eq!(&out[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()), 40);
        assert_eq!(&out[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes(out[20..22].try_into().unwrap()), 1, "PCM");
        assert_eq!(u16::from_le_bytes(out[22..24].try_into().unwrap()), 1, "mono");
        assert_eq!(u32::from_le_bytes(out[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(out[28..32].try_into().unwrap()), 32_000, "byte rate");
        assert_eq!(u16::from_le_bytes(out[32..34].try_into().unwrap()), 2, "block align");
        assert_eq!(u16::from_le_bytes(out[34..36].try_into().unwrap()), 16, "bits");
        assert_eq!(&out[36..40], b"data");
        assert_eq!(u32::from_le_bytes(out[40..44].try_into().unwrap()), 4);
        assert_eq!(&out[44..], &[1, 2, 3, 4]);
    }

    #[test]
    fn with_no_server_set_dictation_is_off_and_a_start_is_refused() {
        let d = Dictation::new(whisper_at("", Duration::from_secs(1)));
        let m = d.models();
        assert_eq!(m["enabled"], false);
        assert_eq!(m["models"], json!([]));
        let err = d.start(&json!({ "dictationId": "d1" }), 1).unwrap_err();
        assert_eq!(err.0, "dictation_unavailable", "{err:?}");
    }

    #[test]
    fn the_settings_file_names_the_server_when_the_environment_does_not() {
        let saved = super::super::settings::Settings { whisper_url: Some("http://w.example/v1".into()), ..Default::default() };
        if std::env::var_os("SESYNC_WHISPER_URL").is_none() {
            assert_eq!(Whisper::configured(&saved).url, "http://w.example/v1");
        }
        assert_eq!(Whisper::configured(&saved).model, "whisper-gpu");
    }

    #[test]
    fn models_lists_the_configured_model_as_ready() {
        let d = dictation_with(&dead_url());
        let m = d.models();
        assert_eq!(m["selectedModelId"], "whisper-gpu");
        assert_eq!(m["dictationMode"], "toggle");
        assert_eq!(m["enabled"], true);
        assert_eq!(m["models"][0]["id"], "whisper-gpu");
        assert_eq!(m["models"][0]["status"], "ready");
    }

    #[test]
    fn finish_success_returns_the_marked_transcript_and_posts_the_wav() {
        let server = fake(ok_text(r#"{"text":" hello from the fake whisper "}"#));
        let d = dictation_with(&server.url);
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        let reply = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap();
        assert_eq!(reply["dictationId"], "d1");
        assert_eq!(reply["text"], "[TRANSCRIBED] hello from the fake whisper");

        let bodies = server.bodies.lock();
        assert_eq!(bodies.len(), 1);
        let body = String::from_utf8_lossy(&bodies[0]);
        assert!(body.contains("name=\"model\"\r\n\r\nwhisper-gpu"), "{body}");
        assert!(body.contains("name=\"language\"\r\n\r\nauto"), "{body}");
        assert!(body.contains("name=\"temperature\"\r\n\r\n0.0"), "{body}");
        assert!(body.contains("name=\"response_format\"\r\n\r\nverbose_json"), "{body}");
        assert!(body.contains("filename=\"dictate.wav\""), "{body}");
        assert!(bodies[0].windows(4).any(|w| w == b"RIFF"), "the file part is a WAV");
    }

    #[test]
    fn finish_with_nothing_heard_returns_empty_text() {
        let server = fake(ok_text(r#"{"text":"   "}"#));
        let d = dictation_with(&server.url);
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        let reply = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap();
        assert_eq!(reply["text"], "");
    }

    #[test]
    fn a_silent_recording_is_nothing_heard_and_the_speech_server_is_not_asked() {
        let server = fake(ok_text(r#"{"text":" Thank you.\n"}"#));
        let d = dictation_with(&server.url);
        // Zeros, and the last bit flickering as some switched-off microphones have it.
        assert_eq!(dictate(&d, &vec![0; 96_000]), "");
        assert_eq!(dictate(&d, &sawtooth(48_000, 0).iter().enumerate().map(|(i, _)| u8::from(i % 64 == 0)).collect::<Vec<_>>()), "");
        assert!(server.bodies.lock().is_empty());
    }

    #[test]
    fn a_phrase_the_recogniser_made_up_is_nothing_heard() {
        // What whisper-gpu answered for three seconds of zeros on 2026-12-24.
        let unsure = r#"{"text":" Thank you.\n","segments":[{"no_speech_prob":1.7e-10,"words":[{"word":" Thank","probability":0.24},{"word":" you","probability":0.99}]}]}"#;
        let sure = r#"{"text":" Thank you.\n","segments":[{"words":[{"word":" Thank","probability":0.93},{"word":" you","probability":0.99}]}]}"#;
        let loud = pcm(48_000);
        let quiet = sawtooth(48_000, 4);
        assert_eq!(dictate(&dictation_with(&fake(ok_text(unsure)).url), &loud), "");
        assert_eq!(dictate(&dictation_with(&fake(ok_text(sure)).url), &quiet), "", "too quiet to have been said");
        assert_eq!(dictate(&dictation_with(&fake(ok_text(sure)).url), &loud), "[TRANSCRIBED] Thank you.", "said on purpose");
        assert_eq!(dictate(&dictation_with(&fake(ok_text(r#"{"text":" [BLANK_AUDIO] "}"#)).url), &loud), "");
        assert_eq!(dictate(&dictation_with(&fake(ok_text(r#"{"text":"Thank you, merge it."}"#)).url), &quiet), "[TRANSCRIBED] Thank you, merge it.");
    }

    #[test]
    fn loudness_is_in_decibels_below_the_loudest_possible() {
        assert_eq!(loudness(&[0; 3200]), Loudness { loudest: -100.0, average: -100.0 });
        let full: Vec<u8> = std::iter::repeat_n(i16::MIN.to_le_bytes(), 1600).flatten().collect();
        assert!(loudness(&full).loudest.abs() < 0.01);
        // One loud tenth of a second in three seconds of zeros.
        let mut late = vec![0; 92_800];
        late.extend_from_slice(&full);
        assert!(loudness(&late).loudest > -0.1 && loudness(&late).average < -10.0);
        assert_eq!(plain_words("E aí? (música) *cough* [BLANK_AUDIO]"), "e ai");
    }

    #[test]
    fn finish_without_any_audio_says_no_audio_was_captured() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        let err = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap_err();
        assert_eq!(err, ("bad_request", "No audio captured".to_string()));
    }

    #[test]
    fn a_server_error_status_is_reported_with_its_code() {
        let server = fake(Reply { status: 503, body: "{}", delay: Duration::ZERO });
        let d = dictation_with(&server.url);
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        let err = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap_err();
        assert_eq!(err.0, "unavailable");
        assert!(err.1.contains("HTTP 503"), "{}", err.1);
    }

    #[test]
    fn a_reply_without_text_is_reported() {
        let server = fake(ok_text(r#"{"error":"model not loaded"}"#));
        let d = dictation_with(&server.url);
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        let err = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap_err();
        assert_eq!(err.0, "unavailable");
        assert!(err.1.contains("has no text"), "{}", err.1);
    }

    #[test]
    fn a_reply_that_is_not_json_is_reported() {
        let server = fake(ok_text("<html>busy</html>"));
        let d = dictation_with(&server.url);
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        let err = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap_err();
        assert_eq!(err.0, "unavailable");
        assert!(err.1.contains("not JSON"), "{}", err.1);
    }

    #[test]
    fn a_slow_server_times_out() {
        let server = fake(Reply { status: 200, body: r#"{"text":"late"}"#, delay: Duration::from_secs(3) });
        let d = Dictation::new(whisper_at(&server.url, Duration::from_millis(300)));
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        let err = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap_err();
        assert_eq!(err.0, "unavailable");
        assert!(err.1.contains("timed out"), "{}", err.1);
    }

    #[test]
    fn a_server_that_does_not_answer_is_replaced_by_its_fallback() {
        let server = fake(ok_text(r#"{"text":" Está pronto. ","language":"portuguese"}"#));
        let whisper = Whisper { fallback_url: server.url.clone(), prompt: "herdr, spidair".into(), ..whisper_at(&dead_url(), Duration::from_secs(5)) };
        let heard = hear(&whisper, &wav(&pcm(1600))).unwrap();
        assert_eq!((heard.text.as_str(), heard.language.as_deref(), heard.fallback), ("Está pronto.", Some("pt"), true));
        let bodies = server.bodies.lock();
        assert!(String::from_utf8_lossy(&bodies[0]).contains("name=\"prompt\"\r\n\r\nherdr, spidair"));
    }

    #[test]
    fn an_unreachable_server_is_reported() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        let err = d.finish(&json!({ "dictationId": "d1" }), 1).unwrap_err();
        assert_eq!(err.0, "unavailable");
        assert!(err.1.contains("unreachable"), "{}", err.1);
    }

    #[test]
    fn a_finished_dictation_is_gone() {
        let server = fake(ok_text(r#"{"text":"once"}"#));
        let d = dictation_with(&server.url);
        d.start(&start_params("d1"), 1).unwrap();
        d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap();
        d.finish(&json!({ "dictationId": "d1" }), 1).unwrap();
        let err = d.chunk(&chunk_params("d1", &pcm(1600)), 1).unwrap_err();
        assert_eq!(err.1, "no dictation is in progress with that id");
    }

    #[test]
    fn start_refuses_a_second_dictation_on_the_same_connection() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        let err = d.start(&start_params("d2"), 1).unwrap_err();
        assert_eq!(err.0, "dictation_already_active");
    }

    #[test]
    fn start_replaces_a_dictation_another_connection_holds() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        d.start(&start_params("d2"), 2).unwrap();
        let err = d.chunk(&chunk_params("d1", &pcm(16)), 1).unwrap_err();
        assert_eq!(err.0, "dictation_stream_not_started");
    }

    #[test]
    fn start_refuses_a_model_this_bridge_does_not_serve() {
        let d = dictation_with(&dead_url());
        let err = d.start(&json!({ "dictationId": "d1", "modelId": "whisper-small" }), 1).unwrap_err();
        assert_eq!(err.0, "bad_request");
        d.start(&json!({ "dictationId": "d1", "modelId": "whisper-gpu" }), 1).unwrap();
    }

    #[test]
    fn a_chunk_before_start_is_refused() {
        let d = dictation_with(&dead_url());
        let err = d.chunk(&chunk_params("d1", &pcm(16)), 1).unwrap_err();
        assert_eq!(err.0, "dictation_stream_not_started");
    }

    #[test]
    fn a_chunk_from_another_connection_is_refused() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        let err = d.chunk(&chunk_params("d1", &pcm(16)), 2).unwrap_err();
        assert_eq!(err.0, "dictation_owner_mismatch");
    }

    #[test]
    fn audio_must_be_16khz_16bit_base64() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        let wrong_rate = json!({ "dictationId": "d1", "audioBase64": STANDARD.encode(pcm(16)), "sampleRate": 44100 });
        assert_eq!(d.chunk(&wrong_rate, 1).unwrap_err().1, "Dictation audio must be 16 kHz");
        let odd = chunk_params("d1", &[1, 2, 3]);
        assert_eq!(d.chunk(&odd, 1).unwrap_err().1, "Dictation audio must be 16-bit samples");
        let not_base64 = json!({ "dictationId": "d1", "audioBase64": "!!!!", "sampleRate": 16000 });
        assert_eq!(d.chunk(&not_base64, 1).unwrap_err().1, "Dictation audio chunk must be base64");
    }

    #[test]
    fn a_chunk_longer_than_five_seconds_is_refused() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        // Five seconds is accepted; one more sample is not.
        d.chunk(&chunk_params("d1", &pcm(SAMPLE_RATE as usize * 5)), 1).unwrap();
        let too_long = json!({
            "dictationId": "d1",
            "audioBase64": "A".repeat(MAX_CHUNK_BASE64_CHARS + 4),
            "sampleRate": 16000
        });
        assert_eq!(d.chunk(&too_long, 1).unwrap_err().1, "Dictation audio chunk is longer than 5 seconds");
    }

    #[test]
    fn a_recording_longer_than_five_minutes_is_refused() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        let five_seconds = pcm(SAMPLE_RATE as usize * 5);
        for _ in 0..(5 * 60 / 5) {
            d.chunk(&chunk_params("d1", &five_seconds), 1).unwrap();
        }
        let err = d.chunk(&chunk_params("d1", &pcm(16)), 1).unwrap_err();
        assert_eq!(err, ("bad_request", "Dictation is longer than 5 minutes".to_string()));
    }

    #[test]
    fn cancel_by_its_own_connection_drops_the_dictation() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        d.cancel(&json!({ "dictationId": "d1" }), 1).unwrap();
        assert_eq!(d.chunk(&chunk_params("d1", &pcm(16)), 1).unwrap_err().0, "dictation_stream_not_started");
    }

    #[test]
    fn cancel_by_another_connection_is_a_no_op() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        let reply = d.cancel(&json!({ "dictationId": "d1" }), 2).unwrap();
        assert_eq!(reply["dictationId"], "d1");
        d.chunk(&chunk_params("d1", &pcm(16)), 1).unwrap();
    }

    #[test]
    fn a_closed_connection_takes_its_dictation_with_it() {
        let d = dictation_with(&dead_url());
        d.start(&start_params("d1"), 1).unwrap();
        d.cancel_connection(2);
        d.chunk(&chunk_params("d1", &pcm(16)), 1).unwrap();
        d.cancel_connection(1);
        assert_eq!(d.chunk(&chunk_params("d1", &pcm(16)), 1).unwrap_err().0, "dictation_stream_not_started");
    }

    /// The PCM of a WAV's `data` chunk, found by walking the RIFF chunks (encoders add others, such as LIST).
    fn data_chunk(wav: &[u8]) -> Option<&[u8]> {
        let mut at = 12;
        while at + 8 <= wav.len() {
            let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().ok()?) as usize;
            let body = wav.get(at + 8..at + 8 + size)?;
            if &wav[at..at + 4] == b"data" {
                return Some(body);
            }
            at += 8 + size + size % 2;
        }
        None
    }

    /// Live smoke: the WAV's audio goes through start, chunk and finish against the real whisper server
    /// (`SESYNC_WHISPER_URL` or the default). Run by hand, once:
    /// `SESYNC_LIVE_WAV=/path/16k-mono.wav cargo test live_whisper -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the live whisper server and SESYNC_LIVE_WAV"]
    fn live_whisper_transcribes_a_wav_through_the_dictation_path() {
        let path = std::env::var("SESYNC_LIVE_WAV").expect("set SESYNC_LIVE_WAV to a 16 kHz mono WAV");
        let bytes = std::fs::read(path).unwrap();
        let pcm = data_chunk(&bytes).expect("the WAV has a data chunk");
        let d = Dictation::new(Whisper::from_env());
        d.start(&start_params("live"), 1).unwrap();
        for piece in pcm.chunks(MAX_CHUNK_BYTES) {
            d.chunk(&chunk_params("live", piece), 1).unwrap();
        }
        let reply = d.finish(&json!({ "dictationId": "live" }), 1).unwrap_or_else(|e| panic!("{}: {}", e.0, e.1));
        let text = reply["text"].as_str().unwrap_or_default();
        println!("LIVE_TRANSCRIPT: {text}");
        assert!(text.starts_with(TRANSCRIBED_PREFIX), "{reply}");
    }

    #[test]
    fn a_failed_transcription_keeps_the_recording_for_another_try() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/audio/transcriptions", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for (stream, reply) in listener.incoming().zip([(503, "{}"), (200, r#"{"text":"said"}"#)]) {
                let mut stream = stream.unwrap();
                read_request(&mut stream);
                let head = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reply.0, reply.1.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(reply.1.as_bytes());
            }
        });
        let dictation = dictation_with(&url);
        dictation.start(&start_params("d"), 1).unwrap();
        dictation.chunk(&chunk_params("d", &[1u8; 3200]), 1).unwrap();
        assert!(dictation.finish(&json!({"dictationId": "d"}), 1).is_err());
        let heard = dictation.finish(&json!({"dictationId": "d"}), 1).expect("the recording is still there");
        assert!(heard["text"].as_str().unwrap().contains("said"), "{heard}");
    }
}
