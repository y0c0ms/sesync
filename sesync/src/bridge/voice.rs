//! Voice mode (`speech.voice.*`): the phone talks to an agent and hears it answer. The phone's microphone audio reaches
//! the machine's speech recogniser, and its spoken answers come back, over the phone's own paired connection: no speech
//! port is opened to a network, and the audio is sealed like every other frame. Protocol: docs/BRIDGE.md, "Voice".
//!
//! `open` starts one event stream per connection; everything slow answers there, so a request never holds the
//! connection while a model works (the server reads one request at a time):
//!   * `audio` appends microphone packets while the user still speaks; `pause` transcribes what is there at once, before
//!     the phone has decided that the sentence is over, and `resume` throws that away; `finish` sends the text;
//!   * `speak` synthesises sentence by sentence and streams each as it is ready; `hush` stops it.
//!
//! Audio is held in memory and dropped with the utterance, the session or the connection. No text is logged.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use parking_lot::{Condvar, Mutex};
use serde_json::{json, Value};

use super::dictation::{self, Transcript, Whisper, SAMPLE_RATE};
use super::opus::{Decoder, Encoder};
use super::rpc::Failure;
use super::speech::{Speech, RATE as SPEECH_RATE};
use super::spoken;
use super::stream::{streamed, Conn, Sink};

/// The capability string `status.get` lists when this bridge serves `speech.voice.*`.
pub const CAPABILITY: &str = "sesync.voice.v1";
/// The longest utterance: five minutes, as dictation.
const MAX_UTTERANCE_SAMPLES: usize = 5 * 60 * SAMPLE_RATE as usize;
/// The packets one `audio` call may carry: five seconds of 20 ms frames.
const MAX_PACKETS_PER_CALL: usize = 250;
/// The longest text one `speak` takes: a spoken line, never a whole written answer.
const MAX_SPEAK_CHARS: usize = 1_200;
/// The sentences that may wait to be spoken.
const MAX_QUEUED_LINES: usize = 32;
const SPEECH_BITRATE: i32 = 24_000;
const SPEECH_FRAME_MS: u32 = 60;
/// Packets per event: few in the first, so the phone can start; more after it, so the framing costs less.
const FIRST_EVENT_PACKETS: usize = 3;
const EVENT_PACKETS: usize = 8;
/// A recogniser idle for this long may have been unloaded (llama-swap's idle limit is 300 s), so the first packet of
/// the next utterance loads it again while the user still speaks.
const REWARM_AFTER: Duration = Duration::from_secs(240);
/// Phrases of its own that the phone may have made when voice mode opens, and their length.
const MAX_PHRASES: usize = 24;
const MAX_PHRASE_CHARS: usize = 120;
const VERSION: u32 = 2;
const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);

/// The speech server that reads answers aloud: an OpenAI-compatible `/v1/audio/speech` (Kokoro-FastAPI).
#[derive(Clone, Debug)]
pub struct Tts {
    /// The server's address, or its speech route. Empty: this machine speaks nothing, and the phone uses its own voice.
    pub url: String,
    pub model: String,
    pub voice: String,
    /// The voice for Portuguese answers; the other one reads every other language.
    pub voice_pt: String,
}

impl Tts {
    /// `SESYNC_TTS_URL`, `_MODEL`, `_VOICE` and `_VOICE_PT`, then the settings file, then the defaults.
    pub fn configured(saved: &super::settings::Settings) -> Tts {
        let var = |name: &str, saved: &Option<String>, default: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| saved.clone())
                .unwrap_or_else(|| default.to_string())
        };
        Tts {
            url: var("SESYNC_TTS_URL", &saved.tts_url, ""),
            model: var("SESYNC_TTS_MODEL", &saved.tts_model, "kokoro"),
            voice: var("SESYNC_TTS_VOICE", &saved.tts_voice, "am_michael"),
            voice_pt: var("SESYNC_TTS_VOICE_PT", &saved.tts_voice_pt, "pm_alex"),
        }
    }

    pub fn origin(&self) -> &str {
        self.url.trim_end_matches('/').trim_end_matches("/v1/audio/speech")
    }

    fn voice_for(&self, language: &str) -> &str {
        if language.starts_with("pt") { &self.voice_pt } else { &self.voice }
    }
}

/// Every connection's voice session, and the two speech servers.
#[derive(Clone)]
pub struct Voice {
    shared: Arc<Shared>,
}

struct Shared {
    whisper: Whisper,
    speech: Speech,
    sessions: Mutex<HashMap<u64, Arc<Session>>>,
    /// When the recogniser last answered.
    heard_at: Mutex<Option<Instant>>,
}

/// One connection's open voice mode.
pub struct Session {
    id: String,
    request_id: Value,
    sink: Sink,
    stop: Arc<AtomicBool>,
    utterance: Mutex<Option<Utterance>>,
    lines: Mutex<Lines>,
    /// Raised by `hush`: a line queued under an older number is dropped, also in the middle of a sentence.
    hushed: AtomicU64,
    /// The turn being followed; a newer `follow` ends the older one's watch.
    turn: Mutex<String>,
    /// What of the answers was passed on, for the next `follow`. None once the answer is over.
    pub follow: Mutex<Option<spoken::Follow>>,
}

struct Utterance {
    id: String,
    next_seq: u64,
    decoder: Option<Decoder>,
    pcm: Vec<i16>,
    /// The transcription started at the last pause. `resume` clears it.
    early: Option<Arc<Job>>,
}

#[derive(Default)]
struct Lines {
    waiting: VecDeque<Line>,
    running: bool,
}

pub struct Line {
    pub speech: String,
    pub text: String,
    pub voice: Option<String>,
    pub language: String,
    pub speed: f64,
    pub pcm: bool,
    /// It begins a speech, so its first sentence is cut at its first pause: sound comes sooner.
    pub first: bool,
    /// Packets of it that the phone already has.
    pub skip: usize,
    epoch: u64,
}

/// A transcription on its own thread, waited for by whoever needs its text.
#[derive(Default)]
struct Job {
    outcome: Mutex<Option<Result<Transcript, String>>>,
    done: Condvar,
}

impl Job {
    fn wait(&self) -> Result<Transcript, String> {
        let mut outcome = self.outcome.lock();
        while outcome.is_none() {
            self.done.wait(&mut outcome);
        }
        outcome.clone().expect("checked above")
    }
}

impl Session {
    /// Send one event on the session's stream. Nothing is sent once the session was closed or replaced.
    pub fn send(&self, event: Value) -> bool {
        !self.stop.load(Ordering::Relaxed) && self.sink.json(&streamed(&self.request_id, event))
    }

    pub fn open(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn following(&self, turn: &str) -> bool {
        *self.turn.lock() == turn
    }

    /// Nobody speaks, and no answer is on its way.
    fn quiet(&self) -> bool {
        self.utterance.lock().is_none() && !self.lines.lock().running && self.follow.lock().as_ref().is_none_or(spoken::Follow::is_over)
    }

    fn close(&self) {
        self.stop.store(true, Ordering::Relaxed);
        *self.utterance.lock() = None;
        self.hush();
    }

    fn hush(&self) {
        self.hushed.fetch_add(1, Ordering::SeqCst);
        self.lines.lock().waiting.clear();
    }

    fn epoch(&self) -> u64 {
        self.hushed.load(Ordering::SeqCst)
    }
}

impl Voice {
    pub fn new(whisper: Whisper, tts: Tts) -> Voice {
        Voice { shared: Arc::new(Shared { whisper, speech: Speech::new(tts), sessions: Mutex::default(), heard_at: Mutex::new(None) }) }
    }

    /// `speech.voice.info`: what this machine can do, so the phone never offers a dead button.
    pub fn info(&self) -> Value {
        let tts = &self.shared.speech.tts;
        json!({
            "version": VERSION,
            "stt": { "available": !self.shared.whisper.url.is_empty(), "model": self.shared.whisper.model },
            "tts": {
                "available": !tts.url.is_empty(),
                "voice": tts.voice,
                "voicePt": tts.voice_pt,
                "voices": if tts.url.is_empty() { Vec::new() } else { voices(tts) },
            },
            "codecs": ["opus", "pcm16"],
            "sampleRate": SAMPLE_RATE,
        })
    }

    /// `speech.voice.open {voiceId}`: the event stream. It replaces the connection's earlier one, loads the recogniser and
    /// wakes the speech server, so the first sentence waits for neither. `version` 2: `follow` knows `byLine`, `speak` knows
    /// `skip`, and there is `phrases`.
    pub fn open(&self, params: &Value, conn: &Conn, id: &Value) -> Result<(), Failure> {
        let voice_id = text_param(params, "voiceId")?;
        let session = Arc::new(Session {
            stop: conn.register(format!("voice:{voice_id}"), id.clone()),
            id: voice_id,
            request_id: id.clone(),
            sink: conn.sink.clone(),
            utterance: Mutex::new(None),
            lines: Mutex::default(),
            hushed: AtomicU64::new(0),
            turn: Mutex::default(),
            follow: Mutex::new(None),
        });
        if let Some(old) = self.shared.sessions.lock().insert(conn.id(), Arc::clone(&session)) {
            old.close();
        }
        session.send(json!({
            "type": "ready",
            "version": VERSION,
            "voiceId": session.id,
            "stt": !self.shared.whisper.url.is_empty(),
            "tts": !self.shared.speech.tts.url.is_empty(),
        }));
        if params["warm"].as_bool() != Some(false) {
            self.warm(&session);
            self.shared.speech.warm();
        }
        eprintln!("bridge: voice {}: open", session.id);
        Ok(())
    }

    /// `speech.voice.phrases {voiceId, phrases: [{text, language}], speed?}`: the sound of what the phone itself may say, as one
    /// `phrase` event each. The phone keeps it, and needs no connection to say that it has none.
    pub fn phrases(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        let session = self.session(params, conn)?;
        let speech = self.shared.speech.clone();
        if speech.tts.url.is_empty() {
            return Err(("speech_unavailable", "this computer has no voice".into()));
        }
        let phrases = params["phrases"].as_array().ok_or_else(|| bad("Missing phrases"))?;
        let text = |p: &Value| p["text"].as_str().filter(|t| !t.is_empty() && t.chars().count() <= MAX_PHRASE_CHARS).map(str::to_string);
        let wanted: Vec<(String, String)> =
            phrases.iter().take(MAX_PHRASES).filter_map(|p| Some((text(p)?, speech.tts.voice_for(p["language"].as_str().unwrap_or("en")).to_string()))).collect();
        let speed = speed_of(params);
        thread::spawn(move || {
            for (text, voice) in wanted {
                // Only while nothing goes on: the speech server makes one thing at a time, and an answer must not wait.
                while session.open() && !session.quiet() {
                    thread::sleep(Duration::from_millis(100));
                }
                if !session.open() {
                    return;
                }
                let Some(Ok(sound)) = speech.sound_later(&text, &voice, speed).wait(|| session.open()) else { continue };
                let packets = Encoder::new(SPEECH_RATE, SPEECH_BITRATE, SPEECH_FRAME_MS).and_then(|mut encoder| {
                    let packets = encoder.push(&sound)?.into_iter().chain(encoder.flush()?);
                    Ok(packets.map(|p| STANDARD.encode(p)).collect::<Vec<_>>())
                });
                let Ok(packets) = packets else { return };
                if !session.send(json!({ "type": "phrase", "text": text, "codec": "opus", "rate": SPEECH_RATE, "packets": packets })) {
                    return;
                }
            }
        });
        Ok(json!({ "accepted": true }))
    }

    /// `speech.voice.close {voiceId}`.
    pub fn close(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        let voice_id = text_param(params, "voiceId")?;
        let mut sessions = self.shared.sessions.lock();
        let ours = sessions.get(&conn.id()).is_some_and(|s| s.id == voice_id);
        if let Some(session) = ours.then(|| sessions.remove(&conn.id())).flatten() {
            session.close();
            conn.stop(Some(&format!("voice:{voice_id}")), None);
        }
        Ok(json!({ "closed": ours }))
    }

    /// Ends the voice mode of a closed connection. Its sink goes with it, so the connection's writer can end.
    pub fn cancel_connection(&self, conn: u64) {
        if let Some(session) = self.shared.sessions.lock().remove(&conn) {
            session.close();
        }
    }

    /// `speech.voice.audio {voiceId, utterance, seq, packets, codec}`. `seq` counts the calls of one utterance from 0. A
    /// call sent twice (a resend after a lost connection) is taken once; a missing one is refused, and `next` says where to
    /// go on, so a sentence with a hole in it is never transcribed as if it were whole.
    pub fn audio(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        let session = self.session(params, conn)?;
        let id = text_param(params, "utterance")?;
        let seq = params["seq"].as_u64().ok_or_else(|| bad("Missing seq"))?;
        let packets = params["packets"].as_array().ok_or_else(|| bad("Missing packets"))?;
        if packets.len() > MAX_PACKETS_PER_CALL {
            return Err(bad("Too many packets in one call"));
        }
        let pcm = match params["codec"].as_str() {
            Some("opus") | None => false,
            Some("pcm16") => true,
            Some(other) => return Err(bad(&format!("Unknown codec {other}"))),
        };
        let mut guard = session.utterance.lock();
        if guard.as_ref().is_none_or(|u| u.id != id) {
            if seq != 0 {
                return Ok(json!({ "next": 0 }));
            }
            *guard = Some(Utterance { id, next_seq: 0, decoder: None, pcm: Vec::new(), early: None });
            let idle = self.shared.heard_at.lock().is_none_or(|at| at.elapsed() > REWARM_AFTER);
            if idle {
                self.warm(&session);
            }
            self.shared.speech.warm();
        }
        let utterance = guard.as_mut().expect("set above");
        if seq != utterance.next_seq {
            return Ok(json!({ "next": utterance.next_seq }));
        }
        for packet in packets {
            let bytes = packet.as_str().and_then(|t| STANDARD.decode(t).ok()).ok_or_else(|| bad("Audio packets must be base64"))?;
            if pcm {
                if bytes.len() % 2 != 0 {
                    return Err(bad("Audio must be 16-bit samples"));
                }
                utterance.pcm.extend(bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)));
            } else {
                if utterance.decoder.is_none() {
                    utterance.decoder = Some(Decoder::new(SAMPLE_RATE).map_err(|m| ("unavailable", m))?);
                }
                let decoder = utterance.decoder.as_mut().expect("set above");
                utterance.pcm.extend(decoder.decode(&bytes).map_err(|m| bad(&m))?);
            }
        }
        if utterance.pcm.len() > MAX_UTTERANCE_SAMPLES {
            *guard = None;
            return Err(bad("The sentence is longer than 5 minutes"));
        }
        utterance.next_seq += 1;
        Ok(json!({ "next": utterance.next_seq }))
    }

    /// `speech.voice.pause {voiceId, utterance}`: the user stopped speaking, perhaps only for a breath. What is there is
    /// transcribed at once and shown as `partial`; if the sentence proves over, its text is already there.
    pub fn pause(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        let session = self.session(params, conn)?;
        let id = text_param(params, "utterance")?;
        let mut guard = session.utterance.lock();
        let Some(utterance) = guard.as_mut().filter(|u| u.id == id && !u.pcm.is_empty()) else {
            return Ok(json!({ "accepted": false }));
        };
        let job = self.transcribe(utterance.pcm.clone());
        utterance.early = Some(Arc::clone(&job));
        drop(guard);
        thread::spawn(move || {
            let Ok(heard) = job.wait() else { return };
            // A sentence that went on has another job, or none: this text is not its text any more.
            let current = session.utterance.lock().as_ref().and_then(|u| u.early.as_ref().map(|e| Arc::ptr_eq(e, &job)));
            if current == Some(true) {
                session.send(json!({ "type": "partial", "utterance": id, "text": heard.text, "language": heard.language }));
            }
        });
        Ok(json!({ "accepted": true }))
    }

    /// `speech.voice.resume {voiceId, utterance}`: the user went on speaking.
    pub fn resume(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        let session = self.session(params, conn)?;
        let id = text_param(params, "utterance")?;
        if let Some(utterance) = session.utterance.lock().as_mut().filter(|u| u.id == id) {
            utterance.early = None;
        }
        Ok(json!({ "accepted": true }))
    }

    /// `speech.voice.finish {voiceId, utterance, calls}`: the sentence is over. `calls` is how many `audio` calls it had;
    /// with fewer here the reply names the missing one. The text comes as `final`, or `heard-error` with the reason.
    pub fn finish(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        let asked = Instant::now();
        let session = self.session(params, conn)?;
        let id = text_param(params, "utterance")?;
        let calls = params["calls"].as_u64();
        let mut guard = session.utterance.lock();
        let have = guard.as_ref().filter(|u| u.id == id).map_or(0, |u| u.next_seq);
        if have == 0 || calls.is_some_and(|n| n > have) {
            return Ok(json!({ "accepted": false, "next": have }));
        }
        let utterance = guard.take().expect("counted above");
        drop(guard);
        let audio_ms = utterance.pcm.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
        let early = utterance.early.is_some();
        let job = utterance.early.unwrap_or_else(|| self.transcribe(utterance.pcm));
        thread::spawn(move || {
            let outcome = job.wait();
            let (words, model) = outcome.as_ref().map_or((0, 0), |h| (h.text.split_whitespace().count(), h.took.as_millis()));
            let waited = asked.elapsed().as_millis();
            eprintln!("bridge: voice {}: {id} heard, {audio_ms} ms of sound, {words} words, model {model} ms, early {early}, waited {waited} ms", session.id);
            let event = match outcome {
                Ok(heard) => json!({
                    "type": "final", "utterance": id, "text": heard.text, "language": heard.language,
                    "timings": {
                        "audioMs": audio_ms, "waitMs": asked.elapsed().as_millis() as u64,
                        "modelMs": heard.took.as_millis() as u64, "early": early, "fallback": heard.fallback,
                    },
                }),
                Err(message) => json!({ "type": "heard-error", "utterance": id, "message": message }),
            };
            session.send(event);
        });
        Ok(json!({ "accepted": true }))
    }

    /// `speech.voice.cancel {voiceId, utterance?}`: what was said is dropped unheard.
    pub fn cancel(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        *self.session(params, conn)?.utterance.lock() = None;
        Ok(json!({ "accepted": true }))
    }

    /// `speech.voice.speak {voiceId, speech, text, language?, voice?, speed?, codec?, first?, skip?}`: read `text` aloud,
    /// after what is already queued. The audio comes as `audio` events, then `spoken`, or `speak-error`. `first:false`: it
    /// goes on a speech. `skip`: as many packets of it are at the phone already.
    pub fn speak(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        let session = self.session(params, conn)?;
        let line = self.line(params, text_param(params, "speech")?, text_param(params, "text")?, &session)?;
        self.queue(&session, line)?;
        Ok(json!({ "accepted": true }))
    }

    /// `speech.voice.hush {voiceId}`: stop speaking now and forget what waits.
    pub fn hush(&self, params: &Value, conn: &Conn) -> Result<Value, Failure> {
        self.session(params, conn)?.hush();
        self.shared.speech.forget_waiting();
        Ok(json!({ "accepted": true }))
    }

    /// `speech.voice.follow {voiceId, turn, terminal, sessionId, speak?, byLine?, after?, since?, ago?, told?}`: watch for the agent's
    /// spoken lines and send each as `answer`, sentence by sentence as they are known. With `byLine` the sound is made ahead and
    /// the phone asks for it (`speak`); without it, as phones before 0.0.77 expect, it is read aloud unasked. `after`, `since` (from the
    /// first reply) and `told` go on with a turn that was followed before the connection was lost; `ago`, in ms, does when that reply
    /// was lost, too. `asked` tells that the agent has the message.
    pub fn follow(&self, params: &Value, ctx: &super::rpc::Ctx, conn: &Conn) -> Result<Value, Failure> {
        let session = self.session(params, conn)?;
        let watch = {
            let mut follow = session.follow.lock();
            let watch = spoken::Watch::start(params, ctx, text_param(params, "turn")?, &mut follow)?;
            *session.turn.lock() = watch.turn.clone();
            watch
        };
        let (after, since) = watch.place();
        let speak = params.get("speak").filter(|s| s.is_object()).cloned();
        let by_line = params["byLine"] == true;
        let voice = self.clone();
        let turn = watch.turn.clone();
        thread::spawn(move || {
            watch.run(&Arc::clone(&session), |piece| {
                let Some(options) = &speak else { return };
                let options = json!({
                    "language": piece.language, "voice": options["voice"], "speed": options["speed"], "codec": options["codec"], "first": piece.first,
                });
                let line = voice.line(&options, turn.clone(), piece.text.to_string(), &session);
                let refused = match line {
                    // Not possible: the phone hears it when it asks.
                    Err(_) if by_line => return,
                    Ok(line) if by_line => return voice.prepare(&line),
                    line => line.and_then(|line| voice.queue(&session, line)),
                };
                if let Err((_, message)) = refused {
                    session.send(json!({ "type": "speak-error", "speech": turn, "message": message }));
                }
            });
        });
        Ok(json!({ "accepted": true, "after": after, "since": since }))
    }

    /// Has the sound of a line made before the phone asks for it.
    fn prepare(&self, line: &Line) {
        let speech = &self.shared.speech;
        speech.prepare(&line.pieces(speech), line.voice(&speech.tts), line.speed);
    }

    fn line(&self, options: &Value, speech: String, text: String, session: &Session) -> Result<Line, Failure> {
        if self.shared.speech.tts.url.is_empty() {
            return Err(("speech_unavailable", "this computer has no voice: set SESYNC_TTS_URL or ttsUrl in the bridge settings".into()));
        }
        if text.chars().count() > MAX_SPEAK_CHARS {
            return Err(bad("That is too long to be read aloud"));
        }
        let voice = options["voice"].as_str().filter(|v| !v.is_empty()).map(str::to_string);
        if voice.as_ref().is_some_and(|v| v.len() > 64 || !v.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-+().".contains(&b))) {
            return Err(bad("Not a voice name"));
        }
        Ok(Line {
            speech,
            text,
            voice,
            language: options["language"].as_str().unwrap_or("en").to_lowercase(),
            speed: speed_of(options),
            first: options["first"].as_bool() != Some(false),
            skip: options["skip"].as_u64().unwrap_or(0) as usize,
            pcm: options["codec"].as_str() == Some("pcm16"),
            epoch: session.epoch(),
        })
    }

    fn queue(&self, session: &Arc<Session>, line: Line) -> Result<(), Failure> {
        let mut lines = session.lines.lock();
        if lines.waiting.len() >= MAX_QUEUED_LINES {
            return Err(bad("Too much is waiting to be spoken"));
        }
        lines.waiting.push_back(line);
        if !std::mem::replace(&mut lines.running, true) {
            let (session, speech) = (Arc::clone(session), self.shared.speech.clone());
            thread::spawn(move || run_lines(&session, &speech));
        }
        Ok(())
    }

    fn session(&self, params: &Value, conn: &Conn) -> Result<Arc<Session>, Failure> {
        let voice_id = text_param(params, "voiceId")?;
        let sessions = self.shared.sessions.lock();
        sessions
            .get(&conn.id())
            .filter(|s| s.id == voice_id && s.open())
            .cloned()
            .ok_or_else(|| ("voice_not_open", "voice mode is not open on this connection".into()))
    }

    fn transcribe(&self, pcm: Vec<i16>) -> Arc<Job> {
        let job = Arc::new(Job::default());
        let (shared, ours) = (Arc::clone(&self.shared), Arc::clone(&job));
        thread::spawn(move || {
            let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
            let outcome = dictation::hear(&shared.whisper, &dictation::wav(&bytes)).map_err(|(_, message)| message);
            if outcome.is_ok() {
                *shared.heard_at.lock() = Some(Instant::now());
            }
            *ours.outcome.lock() = Some(outcome);
            ours.done.notify_all();
        });
        job
    }

    /// Load the recogniser by giving it a moment of silence, and tell the phone when it is ready.
    fn warm(&self, session: &Arc<Session>) {
        if self.shared.whisper.url.is_empty() {
            return;
        }
        let started = Instant::now();
        // Taken now, so a second call does not load it twice.
        *self.shared.heard_at.lock() = Some(started);
        let (session, job, shared) = (Arc::clone(session), self.transcribe(vec![0; SAMPLE_RATE as usize]), Arc::clone(&self.shared));
        session.send(json!({ "type": "warm", "state": "loading" }));
        thread::spawn(move || {
            let event = match job.wait() {
                Ok(_) => json!({ "type": "warm", "state": "ready", "ms": started.elapsed().as_millis() as u64 }),
                Err(message) => {
                    *shared.heard_at.lock() = None;
                    json!({ "type": "warm", "state": "failed", "message": message })
                }
            };
            session.send(event);
        });
    }
}

impl Line {
    /// The pieces its sound is made in.
    fn pieces(&self, speech: &Speech) -> Vec<String> {
        let kept = |text: &str| speech.keeps(text, self.voice(&speech.tts), self.speed);
        let cut = spoken::sentences(&self.text);
        // Cut or not, what is there already is used: a sentence can be asked for again from another place.
        let whole = if self.first { kept(&self.text) } else { !cut.iter().all(|piece| kept(piece)) };
        if whole { vec![self.text.clone()] } else { cut }
    }

    fn voice<'a>(&'a self, tts: &'a Tts) -> &'a str {
        self.voice.as_deref().unwrap_or_else(|| tts.voice_for(&self.language))
    }
}

/// Speak a session's queued lines, one after the other, until none is left.
fn run_lines(session: &Session, speech: &Speech) {
    loop {
        let line = {
            let mut lines = session.lines.lock();
            let next = lines.waiting.pop_front();
            lines.running = next.is_some();
            next
        };
        let Some(line) = line else { return };
        let started = Instant::now();
        let spoken = speak_line(session, speech, &line);
        let how = match &spoken {
            Ok(Some(ms)) => format!("sent, {ms} ms of sound"),
            Ok(None) => "hushed".to_string(),
            Err(message) => format!("not spoken: {message}"),
        };
        let (chars, skip) = (line.text.chars().count(), line.skip);
        eprintln!("bridge: voice {}: {} {chars} characters, skip {skip}, {how}, after {} ms", session.id, line.speech, started.elapsed().as_millis());
        match spoken {
            Ok(Some(_)) => session.send(json!({ "type": "spoken", "speech": line.speech })),
            Ok(None) => continue,
            Err(message) => session.send(json!({ "type": "speak-error", "speech": line.speech, "message": message })),
        };
    }
}

/// One line, piece by piece. The length of its sound, or None when it was hushed.
fn speak_line(session: &Session, speech: &Speech, line: &Line) -> Result<Option<u64>, String> {
    let live = || session.open() && session.epoch() == line.epoch;
    let mut encoder = Encoder::new(SPEECH_RATE, SPEECH_BITRATE, SPEECH_FRAME_MS)?;
    let (mut events, mut skip, mut samples) = (0u64, line.skip, 0u64);
    let pieces = line.pieces(speech);
    // The later ones are made while the first is on its way.
    speech.prepare(&pieces, line.voice(&speech.tts), line.speed);
    for (index, piece) in pieces.iter().enumerate() {
        let started = Instant::now();
        let make = || speech.sound(piece, line.voice(&speech.tts), line.speed).wait(live);
        // Once more: another phone's "stop" may have thrown it off the list, and a speech server may stumble.
        let made = match make() {
            Some(Err(_)) => make(),
            made => made,
        };
        let Some(sound) = made.transpose()? else { return Ok(None) };
        let waited = started.elapsed().as_millis() as u64;
        samples += sound.len() as u64;
        let packets: Vec<String> = if line.pcm {
            sound.chunks(SPEECH_RATE as usize / 10).map(|c| STANDARD.encode(c.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>())).collect()
        } else {
            let packets = encoder.push(&sound)?.into_iter().chain(encoder.flush()?);
            packets.map(|p| STANDARD.encode(p)).collect()
        };
        let had = skip.min(packets.len());
        skip -= had;
        let mut rest = &packets[had..];
        let mut first = true;
        while !rest.is_empty() {
            if !live() {
                return Ok(None);
            }
            let (batch, later) = rest.split_at(rest.len().min(if events == 0 { FIRST_EVENT_PACKETS } else { EVENT_PACKETS }));
            rest = later;
            let mut event = json!({
                "type": "audio", "speech": line.speech, "seq": events, "sentence": index,
                "codec": if line.pcm { "pcm16" } else { "opus" }, "rate": SPEECH_RATE, "packets": batch,
            });
            if std::mem::take(&mut first) {
                event["text"] = json!(piece);
                event["synthMs"] = json!(waited);
            }
            events += 1;
            if !session.send(event) {
                return Ok(None);
            }
        }
    }
    Ok(live().then_some(samples * 1000 / u64::from(SPEECH_RATE)))
}

/// The names of the server's voices, or none when it does not list them.
fn voices(tts: &Tts) -> Vec<String> {
    let agent = crate::http_agent::agent(PROBE_TIMEOUT);
    let Ok(response) = agent.get(&format!("{}/v1/audio/voices", tts.origin())).call() else { return Vec::new() };
    let Ok(list) = response.into_json::<Value>() else { return Vec::new() };
    let named = |v: &Value| v.as_str().or_else(|| v["id"].as_str()).map(str::to_string);
    list["voices"].as_array().into_iter().flatten().filter_map(named).take(200).collect()
}

fn speed_of(options: &Value) -> f64 {
    options["speed"].as_f64().unwrap_or(1.0).clamp(0.5, 2.0)
}

fn bad(message: &str) -> Failure {
    ("bad_request", message.to_string())
}

fn text_param(params: &Value, key: &str) -> Result<String, Failure> {
    params[key].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).ok_or_else(|| bad(&format!("Missing {key}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::e2ee::Channel;
    use crate::bridge::testkit::{self, FakeHerdr};
    use crypto_box::SecretKey;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
    use tokio_tungstenite::tungstenite::Message;

    /// Long: other builds may take the processor.
    const PATIENCE: Duration = Duration::from_secs(30);

    /// A speech server on loopback: `answer` gets the path and the body, and gives the reply's body after its delay.
    fn server(answer: impl Fn(&str, &str) -> (Duration, Vec<u8>) + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let answer = Arc::new(answer);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let answer = Arc::clone(&answer);
                thread::spawn(move || {
                    let mut stream = stream;
                    let (mut data, mut buf) = (Vec::new(), [0u8; 8192]);
                    let (head, body) = loop {
                        let n = stream.read(&mut buf).unwrap_or(0);
                        data.extend_from_slice(&buf[..n]);
                        let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                            if n == 0 {
                                return;
                            }
                            continue;
                        };
                        let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                        let length: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
                        if data.len() >= end + 4 + length || n == 0 {
                            break (head, String::from_utf8_lossy(&data[end + 4..]).into_owned());
                        }
                    };
                    let (delay, reply) = answer(head.split(' ').nth(1).unwrap_or(""), &body);
                    thread::sleep(delay);
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reply.len());
                    let _ = stream.write_all(&reply);
                });
            }
        });
        url
    }

    /// Hears the length of what it gets: `16000 bytes` for half a second.
    fn hearing(delay: Duration) -> Whisper {
        let url = server(move |_, body| {
            let bytes = body.find("data").map_or(0, |_| body.len());
            (delay, format!(r#"{{"text":" heard {} ","language":"portuguese"}}"#, if bytes > 60_000 { "long" } else { "short" }).into_bytes())
        });
        Whisper { url, model: "w".into(), language: "auto".into(), timeout: PATIENCE, fallback_url: String::new(), prompt: String::new() }
    }

    /// Speaks a tenth of a second for each word.
    fn speaking() -> Tts {
        let url = server(|path, body| {
            assert!(path == "/v1/audio/speech" || path == "/v1/audio/voices", "{path}");
            let said: Value = serde_json::from_str(body).unwrap_or_default();
            let words = said["input"].as_str().unwrap_or("").split_whitespace().count();
            (Duration::from_millis(20), vec![1u8; words * 4_800])
        });
        Tts { url, model: "kokoro".into(), voice: "am_michael".into(), voice_pt: "pm_alex".into() }
    }

    fn silent() -> Tts {
        Tts { url: String::new(), model: String::new(), voice: String::new(), voice_pt: String::new() }
    }

    struct Phone {
        conn: Conn,
        rx: UnboundedReceiver<Message>,
        channel: Arc<Channel>,
    }

    impl Phone {
        fn new() -> Phone {
            let (client, server) = (SecretKey::from_slice(&[1u8; 32]).unwrap(), SecretKey::from_slice(&[2u8; 32]).unwrap());
            let channel = Arc::new(Channel::new(&client.public_key(), &server));
            let (tx, rx) = unbounded_channel();
            Phone { conn: Conn::new(Sink::new(tx, Arc::clone(&channel))), rx, channel }
        }

        fn open(&self, voice: &Voice) {
            voice.open(&json!({ "voiceId": "v", "warm": false }), &self.conn, &json!("r")).unwrap();
        }

        /// The next event of one of `kinds`.
        fn event(&mut self, kinds: &[&str]) -> Value {
            let until = Instant::now() + PATIENCE;
            while Instant::now() < until {
                let Ok(Message::Text(text)) = self.rx.try_recv() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let event: Value = serde_json::from_str(&self.channel.open(text.as_str()).unwrap()).unwrap();
                if kinds.contains(&event["result"]["type"].as_str().unwrap_or("")) {
                    return event["result"].clone();
                }
            }
            panic!("no {kinds:?} event");
        }
    }

    fn sound(seq: u64, ms: usize) -> Value {
        json!({ "voiceId": "v", "utterance": "u1", "seq": seq, "codec": "pcm16", "packets": [STANDARD.encode(vec![0u8; ms * 32])] })
    }

    const U1: fn() -> Value = || json!({ "voiceId": "v", "utterance": "u1" });

    #[test]
    fn a_call_sent_twice_counts_once_and_a_missing_one_is_asked_for() {
        let (voice, mut phone) = (Voice::new(hearing(Duration::ZERO), silent()), Phone::new());
        phone.open(&voice);
        assert_eq!(voice.audio(&sound(3, 100), &phone.conn).unwrap()["next"], 0, "a sentence starts at its beginning");
        for (seq, next) in [(0, 1), (1, 2), (1, 2), (0, 2), (5, 2), (2, 3)] {
            assert_eq!(voice.audio(&sound(seq, 100), &phone.conn).unwrap()["next"], next);
        }
        let early = voice.finish(&json!({ "voiceId": "v", "utterance": "u1", "calls": 4 }), &phone.conn).unwrap();
        assert_eq!(early, json!({ "accepted": false, "next": 3 }));
        assert_eq!(voice.finish(&json!({ "voiceId": "v", "utterance": "u1", "calls": 3 }), &phone.conn).unwrap()["accepted"], true);
        let heard = phone.event(&["final"]);
        assert_eq!((heard["text"].as_str(), heard["language"].as_str()), (Some("heard short"), Some("pt")));
        assert_eq!(heard["timings"]["audioMs"], 300);
    }

    #[test]
    fn a_pause_is_transcribed_early_and_a_sentence_that_goes_on_is_transcribed_again() {
        let (voice, mut phone) = (Voice::new(hearing(Duration::from_millis(300)), silent()), Phone::new());
        phone.open(&voice);
        voice.audio(&sound(0, 500), &phone.conn).unwrap();
        voice.pause(&U1(), &phone.conn).unwrap();
        assert_eq!(phone.event(&["partial"])["text"], "heard short");
        voice.resume(&U1(), &phone.conn).unwrap();
        voice.audio(&sound(1, 2_500), &phone.conn).unwrap();
        voice.finish(&U1(), &phone.conn).unwrap();
        let heard = phone.event(&["final"]);
        assert_eq!((heard["text"].as_str(), heard["timings"]["early"].as_bool()), (Some("heard long"), Some(false)));

        voice.audio(&json!({ "voiceId": "v", "utterance": "u2", "seq": 0, "codec": "pcm16", "packets": [STANDARD.encode([0u8; 6_400])] }), &phone.conn).unwrap();
        voice.pause(&json!({ "voiceId": "v", "utterance": "u2" }), &phone.conn).unwrap();
        thread::sleep(Duration::from_millis(400));
        voice.finish(&json!({ "voiceId": "v", "utterance": "u2" }), &phone.conn).unwrap();
        let heard = phone.event(&["final"]);
        assert_eq!(heard["timings"]["early"], true);
        assert!(heard["timings"]["waitMs"].as_u64().unwrap() < 200, "the text was there already: {heard}");
    }

    #[test]
    fn a_spoken_line_comes_sentence_by_sentence_as_opus_and_stops_when_hushed() {
        let (voice, mut phone) = (Voice::new(hearing(Duration::ZERO), speaking()), Phone::new());
        phone.open(&voice);
        let say = |id: &str, text: &str| voice.speak(&json!({ "voiceId": "v", "speech": id, "text": text }), &phone.conn).unwrap();
        say("a", "The build is green. Two tests were slow.");
        let (mut texts, mut packets, mut decoder) = (Vec::new(), 0, Decoder::new(SPEECH_RATE).unwrap());
        loop {
            let event = phone.event(&["audio", "spoken"]);
            if event["type"] == "spoken" {
                break;
            }
            texts.extend(event["text"].as_str().map(str::to_string));
            for packet in event["packets"].as_array().unwrap() {
                let pcm = decoder.decode(&STANDARD.decode(packet.as_str().unwrap()).unwrap()).unwrap();
                assert_eq!(pcm.len(), (SPEECH_RATE * SPEECH_FRAME_MS / 1000) as usize);
                packets += 1;
            }
        }
        assert_eq!(texts, ["The build is green.", "Two tests were slow."]);
        // 400 ms each: six whole frames and one filled up.
        assert_eq!(packets, 14);

        let long = vec!["word"; 60].join(" ") + ".";
        voice.speak(&json!({ "voiceId": "v", "speech": "b", "text": long }), &phone.conn).unwrap();
        voice.speak(&json!({ "voiceId": "v", "speech": "c", "text": long }), &phone.conn).unwrap();
        voice.hush(&U1(), &phone.conn).unwrap();
        voice.speak(&json!({ "voiceId": "v", "speech": "d", "text": "Done." }), &phone.conn).unwrap();
        assert_eq!(phone.event(&["spoken"])["speech"], "d", "b and c were hushed");
    }

    #[test]
    fn without_a_voice_server_speaking_is_refused_and_info_says_so() {
        let (voice, phone) = (Voice::new(hearing(Duration::ZERO), silent()), Phone::new());
        phone.open(&voice);
        assert_eq!(voice.speak(&json!({ "voiceId": "v", "speech": "a", "text": "Hi." }), &phone.conn).unwrap_err().0, "speech_unavailable");
        assert_eq!(voice.info()["tts"]["available"], false);
    }

    #[test]
    fn a_closed_connection_takes_its_voice_mode_and_audio_with_it() {
        let (voice, phone, other) = (Voice::new(hearing(Duration::ZERO), silent()), Phone::new(), Phone::new());
        phone.open(&voice);
        voice.audio(&sound(0, 100), &phone.conn).unwrap();
        assert_eq!(voice.audio(&sound(1, 100), &other.conn).unwrap_err().0, "voice_not_open");
        voice.cancel_connection(phone.conn.id());
        assert_eq!(voice.audio(&sound(1, 100), &phone.conn).unwrap_err().0, "voice_not_open");
        assert!(voice.shared.sessions.lock().is_empty());
    }

    /// A chat in a pane, with a journal the test writes.
    struct Chat {
        ctx: crate::bridge::rpc::Ctx,
        herdr: Arc<FakeHerdr>,
        terminal: String,
        journal: std::path::PathBuf,
    }

    impl Chat {
        fn new(name: &str) -> Chat {
            let dir = testkit::sandbox(name);
            let journal = dir.join("chat.jsonl");
            std::fs::write(&journal, "").unwrap();
            let mut conversation = testkit::conversation("chat", dir.to_str().unwrap());
            conversation.key = journal.to_string_lossy().into_owned();
            let herdr = FakeHerdr::new();
            let terminal = herdr.open_tab("w", "chat", dir.to_str().unwrap(), &["omp"]).terminal_id;
            let ctx = testkit::ctx_on(vec![conversation], Arc::clone(&herdr) as Arc<dyn super::super::herdr::Herdr>, Default::default(), &dir);
            let chat = Chat { ctx, herdr, terminal, journal };
            chat.answer("SPOKEN: An old line.\n---\nOld.", "stop");
            chat.herdr.set_status(&chat.terminal, "working");
            chat
        }

        fn append(&self, message: Value) {
            let mut file = std::fs::OpenOptions::new().append(true).open(&self.journal).unwrap();
            writeln!(file, "{}", json!({ "type": "message", "id": "x", "message": message })).unwrap();
        }

        /// The user's message, as the agent took it up.
        fn asks(&self, text: &str) {
            thread::sleep(Duration::from_millis(5));
            self.append(json!({ "role": "user", "timestamp": super::super::spoken_lines::now_ms(), "content": text }));
        }

        fn answer(&self, text: &str, stop: &str) {
            self.append(json!({ "role": "assistant", "stopReason": stop, "content": [{ "type": "text", "text": text }] }));
        }

        fn follow(&self, voice: &Voice, phone: &Phone, turn: &str, more: Value) -> Value {
            let mut params = json!({ "voiceId": "v", "turn": turn, "terminal": self.terminal, "sessionId": "ident-chat", "speak": {}, "byLine": true });
            params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            voice.follow(&params, &self.ctx, &phone.conn).unwrap()
        }
    }

    fn told(event: &Value) -> (&str, Vec<&str>) {
        (event["turn"].as_str().unwrap(), event["pieces"].as_array().unwrap().iter().filter_map(Value::as_str).collect())
    }

    #[test]
    fn every_line_of_an_answer_is_told_once_and_its_sound_waits_to_be_asked_for() {
        let (chat, voice, mut phone) = (Chat::new("voice-follow"), Voice::new(hearing(Duration::ZERO), speaking()), Phone::new());
        phone.open(&voice);
        chat.follow(&voice, &phone, "t1", json!({}));
        chat.asks("[voice] e agora?");
        chat.answer("SPOKEN: Vou ver.", "toolUse");
        let first = phone.event(&["answer", "audio"]);
        assert_eq!((told(&first), first["complete"].as_bool(), first["language"].as_str()), (("t1", vec!["Vou ver."]), Some(true), Some("pt")));
        chat.answer("SPOKEN: A compilação está verde. Dois testes foram lentos.\n---\nO resto.", "stop");
        let second = phone.event(&["answer", "audio"]);
        assert_eq!(told(&second), ("t1", vec!["A compilação está verde.", "Dois testes foram lentos."]));
        assert_ne!(first["line"], second["line"]);
        // Said again at the end, with one more sentence.
        chat.answer("SPOKEN: Dois testes foram lentos. É tudo.", "stop");
        let third = phone.event(&["answer", "audio"]);
        assert_eq!((told(&third).1, third["from"].as_u64(), third["upTo"].as_u64()), (vec!["É tudo."], Some(0), Some(2)));
        chat.herdr.set_status(&chat.terminal, "idle");
        assert_eq!(phone.event(&["answer", "audio", "turn-end"]), json!({ "type": "turn-end", "turn": "t1", "answered": true }));
        // A job has finished, and the agent tells of it by itself.
        chat.answer("SPOKEN: The tests are done.", "stop");
        assert_eq!(told(&phone.event(&["answer", "audio", "turn-end"])), ("t1", vec!["The tests are done."]));
    }

    #[test]
    fn a_message_sent_during_an_answer_loses_nothing_of_it() {
        let (chat, voice, mut phone) = (Chat::new("voice-follow-two"), Voice::new(hearing(Duration::ZERO), speaking()), Phone::new());
        phone.open(&voice);
        chat.follow(&voice, &phone, "t1", json!({}));
        chat.asks("[voice] one");
        chat.answer("SPOKEN: I look.", "toolUse");
        assert_eq!(told(&phone.event(&["answer"])), ("t1", vec!["I look."]));
        chat.follow(&voice, &phone, "t2", json!({}));
        chat.answer("SPOKEN: One is fine.", "stop");
        assert_eq!(told(&phone.event(&["answer"])).1, ["One is fine."], "I look. is not told again");
        chat.asks("[voice] two");
        chat.answer("No line here.", "stop");
        assert_eq!(told(&phone.event(&["answer"])), ("t2", vec!["No line here."]));
        chat.herdr.set_status(&chat.terminal, "idle");
        assert_eq!(phone.event(&["answer", "turn-end"])["type"], "turn-end");
    }

    #[test]
    fn a_new_connection_goes_on_where_the_old_one_was_lost() {
        let (chat, voice, mut lost) = (Chat::new("voice-follow-lost"), Voice::new(hearing(Duration::ZERO), speaking()), Phone::new());
        lost.open(&voice);
        let place = chat.follow(&voice, &lost, "t1", json!({}));
        chat.asks("[voice] one");
        chat.answer("SPOKEN: I look. It takes a while.", "toolUse");
        let line = lost.event(&["answer"])["line"].as_str().unwrap().to_string();
        voice.cancel_connection(lost.conn.id());
        chat.answer("SPOKEN: One is fine.", "stop");

        let mut phone = Phone::new();
        phone.open(&voice);
        let resume = json!({ "after": place["after"], "since": place["since"], "told": { line: 1 } });
        chat.follow(&voice, &phone, "t1", resume);
        assert_eq!(told(&phone.event(&["answer"])), ("t1", vec!["It takes a while."]));
        assert_eq!(told(&phone.event(&["answer"])), ("t1", vec!["One is fine."]));
    }

    #[test]
    fn a_phone_that_lost_every_reply_learns_that_its_message_arrived() {
        let (chat, voice, mut phone) = (Chat::new("voice-follow-ago"), Voice::new(hearing(Duration::ZERO), speaking()), Phone::new());
        chat.asks("[voice] one");
        chat.answer("SPOKEN: One is fine.", "stop");
        phone.open(&voice);
        chat.follow(&voice, &phone, "t1", json!({ "ago": 300 }));
        assert_eq!(phone.event(&["asked", "answer"]), json!({ "type": "asked", "turn": "t1" }));
        assert_eq!(told(&phone.event(&["asked", "answer"])), ("t1", vec!["One is fine."]));
        chat.follow(&voice, &phone, "t2", json!({}));
        chat.herdr.set_status(&chat.terminal, "idle");
        // Nothing was asked since: the start of a turn is given its time.
        assert!(!voice.shared.sessions.lock().values().any(|s| s.follow.lock().as_ref().is_some_and(spoken::Follow::is_over)));
    }

    #[test]
    fn an_older_phone_hears_the_answer_without_asking() {
        let (chat, voice, mut phone) = (Chat::new("voice-follow-old"), Voice::new(hearing(Duration::ZERO), speaking()), Phone::new());
        phone.open(&voice);
        chat.follow(&voice, &phone, "t1", json!({ "byLine": false, "told": 1 }));
        chat.asks("[voice] one");
        chat.answer("SPOKEN: I look. One is fine.", "stop");
        let answer = phone.event(&["answer"]);
        assert_eq!((told(&answer), answer.get("line")), (("t1", vec!["One is fine."]), None));
        let sound = phone.event(&["audio"]);
        assert_eq!((sound["speech"].as_str(), sound["text"].as_str()), (Some("t1"), Some("One is fine.")));
    }

    #[test]
    fn the_speech_server_makes_one_text_at_a_time_in_the_order_they_are_heard() {
        let (busy, asked) = (Arc::new(AtomicU64::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (ours, texts) = (Arc::clone(&busy), Arc::clone(&asked));
        let url = server(move |_, body| {
            assert_eq!(ours.fetch_add(1, Ordering::SeqCst), 0, "two at once");
            thread::sleep(Duration::from_millis(30));
            texts.lock().push(serde_json::from_str::<Value>(body).unwrap()["input"].as_str().unwrap().to_string());
            ours.fetch_sub(1, Ordering::SeqCst);
            (Duration::ZERO, vec![1u8; 4_800])
        });
        let (voice, mut phone) = (Voice::new(hearing(Duration::ZERO), Tts { url, ..speaking() }), Phone::new());
        phone.open(&voice);
        voice.speak(&json!({ "voiceId": "v", "speech": "a", "text": "One is here. Two is here." }), &phone.conn).unwrap();
        let phrases = json!({ "voiceId": "v", "phrases": [{ "text": "Still working.", "language": "en" }] });
        voice.phrases(&phrases, &phone.conn).unwrap();
        voice.speak(&json!({ "voiceId": "v", "speech": "a", "text": "Three.", "first": false }), &phone.conn).unwrap();
        assert_eq!(phone.event(&["phrase"])["text"], "Still working.");
        assert_eq!(*asked.lock(), ["One is here.", "Two is here.", "Three.", "Still working."]);

        // What was not made when he said stop is not made at all, and can be asked for again.
        voice.speak(&json!({ "voiceId": "v", "speech": "b", "text": "Four is here. Five is here. Six is here." }), &phone.conn).unwrap();
        voice.hush(&U1(), &phone.conn).unwrap();
        voice.speak(&json!({ "voiceId": "v", "speech": "c", "text": "Six is here." }), &phone.conn).unwrap();
        assert_eq!(phone.event(&["spoken", "speak-error"]), json!({ "type": "spoken", "speech": "c" }));
        assert!(!asked.lock().iter().any(|text| text == "Five is here."));
    }

    #[test]
    fn what_the_phone_has_of_a_line_is_not_sent_again_and_a_kept_sound_is_not_made_again() {
        let made = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&made);
        let url = server(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            (Duration::ZERO, vec![1u8; 48_000])
        });
        let tts = Tts { url, ..speaking() };
        let (voice, mut phone) = (Voice::new(hearing(Duration::ZERO), tts), Phone::new());
        phone.open(&voice);
        let mut packets = |skip: u64| {
            voice.speak(&json!({ "voiceId": "v", "speech": "a", "text": "One second.", "skip": skip }), &phone.conn).unwrap();
            let mut count = 0;
            loop {
                let event = phone.event(&["audio", "spoken"]);
                if event["type"] == "spoken" {
                    return count;
                }
                count += event["packets"].as_array().unwrap().len();
            }
        };
        let whole = packets(0);
        assert_eq!((packets(5), packets(99)), (whole - 5, 0));
        assert_eq!(made.load(Ordering::SeqCst), 1);
    }
}
