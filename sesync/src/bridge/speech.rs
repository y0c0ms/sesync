//! Text to sound: the pieces a line is read in, made by the speech server before the phone asks for them, and kept for a
//! while. An answer's sentences are made the moment they are known, so the way to the phone and back costs nothing; a
//! sentence that is asked for again (a lost connection, "repeat") is there at once.
//!
//! The speech server gets one text at a time, in the order they are to be heard: two at once take each other's processor,
//! and the first one, which somebody waits for, comes last.

use std::collections::VecDeque;
use std::io::Read;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use serde_json::json;

use super::voice::Tts;

/// Kokoro's sample rate, which every OpenAI-compatible speech server uses for `pcm`.
pub const RATE: u32 = 24_000;
/// Pieces kept: the last answers and what the phone itself says. About 150 KB each, in memory only.
const KEPT: usize = 96;
const TIMEOUT: Duration = Duration::from_secs(60);
/// A speech server that has not spoken for this long takes seconds for the next sentence.
const COLD_AFTER: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    voice: String,
    /// In thousandths.
    speed: u32,
    text: String,
}

#[derive(Default)]
pub struct Sound {
    made: Mutex<Option<Result<Vec<i16>, String>>>,
    done: Condvar,
}

impl Sound {
    /// The samples, once they are made. None when `wanted` ends before that.
    pub fn wait(&self, wanted: impl Fn() -> bool) -> Option<Result<Vec<i16>, String>> {
        let mut made = self.made.lock();
        while made.is_none() {
            if !wanted() {
                return None;
            }
            self.done.wait_for(&mut made, Duration::from_millis(50));
        }
        made.clone()
    }
}

/// Oldest first.
type Kept = VecDeque<(Key, Arc<Sound>)>;

/// What is still to be made, and whether somebody is at it.
#[derive(Default)]
struct Waiting {
    texts: VecDeque<(Key, Arc<Sound>)>,
    /// What nobody waits for yet: made when there is nothing else.
    later: VecDeque<(Key, Arc<Sound>)>,
    running: bool,
}

/// The speech server, and what it made last.
#[derive(Clone)]
pub struct Speech {
    pub tts: Tts,
    kept: Arc<Mutex<Kept>>,
    waiting: Arc<Mutex<Waiting>>,
    spoke_at: Arc<Mutex<Option<Instant>>>,
}

impl Speech {
    pub fn new(tts: Tts) -> Speech {
        Speech { tts, kept: Arc::default(), waiting: Arc::default(), spoke_at: Arc::default() }
    }

    /// The sound of `text`: the one that is kept or being made, or else a new one.
    pub fn sound(&self, text: &str, voice: &str, speed: f64) -> Arc<Sound> {
        self.get(text, voice, speed, true)
    }

    /// The same for a text that nobody waits for.
    pub fn sound_later(&self, text: &str, voice: &str, speed: f64) -> Arc<Sound> {
        self.get(text, voice, speed, false)
    }

    fn get(&self, text: &str, voice: &str, speed: f64, now: bool) -> Arc<Sound> {
        let key = Key { voice: voice.to_string(), speed: (speed * 1000.0).round() as u32, text: text.to_string() };
        let mut kept = self.kept.lock();
        if let Some(at) = kept.iter().position(|(k, _)| *k == key) {
            let found = kept.remove(at).expect("found above");
            let sound = Arc::clone(&found.1);
            kept.push_back(found);
            drop(kept);
            let mut waiting = self.waiting.lock();
            if let Some(at) = waiting.later.iter().position(|(k, _)| now && *k == key) {
                let wanted = waiting.later.remove(at).expect("found above");
                waiting.texts.push_back(wanted);
            }
            return sound;
        }
        let sound = Arc::new(Sound::default());
        kept.push_back((key.clone(), Arc::clone(&sound)));
        if kept.len() > KEPT {
            kept.pop_front();
        }
        drop(kept);
        let mut waiting = self.waiting.lock();
        if now { &mut waiting.texts } else { &mut waiting.later }.push_back((key, Arc::clone(&sound)));
        if !std::mem::replace(&mut waiting.running, true) {
            let speech = self.clone();
            thread::spawn(move || speech.make_all());
        }
        sound
    }

    fn make_all(&self) {
        loop {
            let next = {
                let mut waiting = self.waiting.lock();
                let next = waiting.texts.pop_front().or_else(|| waiting.later.pop_front());
                waiting.running = next.is_some();
                next
            };
            let Some((key, sound)) = next else { return };
            let made = self.synthesise(&key);
            if made.is_err() {
                // The next one who asks tries again.
                self.kept.lock().retain(|(k, _)| *k != key);
            }
            *sound.made.lock() = Some(made);
            sound.done.notify_all();
        }
    }

    /// He does not want to hear what is not made yet: the next answer does not wait for it.
    pub fn forget_waiting(&self) {
        let dropped: Vec<_> = self.waiting.lock().texts.drain(..).collect();
        self.kept.lock().retain(|(k, _)| !dropped.iter().any(|(d, _)| d == k));
        for (_, sound) in dropped {
            *sound.made.lock() = Some(Err("it was not wanted any more".into()));
            sound.done.notify_all();
        }
    }

    /// Whether the sound of `text` is there, or on its way.
    pub fn keeps(&self, text: &str, voice: &str, speed: f64) -> bool {
        let speed = (speed * 1000.0).round() as u32;
        self.kept.lock().iter().any(|(k, _)| k.text == text && k.voice == voice && k.speed == speed)
    }

    /// Has `texts` made, in this order.
    pub fn prepare(&self, texts: &[String], voice: &str, speed: f64) {
        if !self.tts.url.is_empty() {
            for text in texts {
                let _ = self.sound(text, voice, speed);
            }
        }
    }

    /// Wakes a speech server that has been quiet, while the user still speaks.
    pub fn warm(&self) {
        let mut spoke_at = self.spoke_at.lock();
        if self.tts.url.is_empty() || spoke_at.is_some_and(|at| at.elapsed() < COLD_AFTER) {
            return;
        }
        // Taken now, so a second call does not wake it twice.
        *spoke_at = Some(Instant::now());
        drop(spoke_at);
        let speech = self.clone();
        thread::spawn(move || {
            let key = Key { voice: speech.tts.voice.clone(), speed: 1000, text: "Ready.".into() };
            let started = Instant::now();
            match speech.synthesise(&key) {
                Ok(_) => eprintln!("bridge: voice: the speech server woke up in {} ms", started.elapsed().as_millis()),
                Err(message) => eprintln!("bridge: voice: the speech server did not wake up: {message}"),
            }
        });
    }

    fn synthesise(&self, key: &Key) -> Result<Vec<i16>, String> {
        let body = json!({
            "model": self.tts.model,
            "input": key.text,
            "voice": key.voice,
            "speed": f64::from(key.speed) / 1000.0,
            "response_format": "pcm",
            "stream": true,
        });
        let agent = crate::http_agent::agent(TIMEOUT);
        let route = format!("{}/v1/audio/speech", self.tts.origin());
        let response = match agent.post(&route).set("Content-Type", "application/json").send_string(&body.to_string()) {
            Ok(response) => response,
            Err(ureq::Error::Status(code, _)) => return Err(format!("the voice server answered HTTP {code}")),
            Err(ureq::Error::Transport(t)) => return Err(format!("the voice server is unreachable: {}", t.kind())),
        };
        let mut bytes = Vec::new();
        response.into_reader().read_to_end(&mut bytes).map_err(|e| format!("the voice server stopped in the middle: {e}"))?;
        *self.spoke_at.lock() = Some(Instant::now());
        Ok(bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect())
    }
}
