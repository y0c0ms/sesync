//! Opus for voice over the bridge (`voice.rs`): mono speech, one packet per 20 ms or 60 ms frame. A safe face over
//! `unsafe-libopus` (libopus translated to Rust), which keeps the C calling convention: every `unsafe` block of the
//! bridge's audio is in this file.

use unsafe_libopus::{
    opus_decode, opus_decoder_create, opus_decoder_destroy, opus_encode, opus_encoder_create, opus_encoder_ctl,
    opus_encoder_destroy, OpusDecoder, OpusEncoder, OPUS_APPLICATION_VOIP, OPUS_OK, OPUS_SET_BITRATE_REQUEST,
};

/// The longest frame an Opus packet holds, in seconds as a fraction: 120 ms.
const MAX_FRAME_MS: usize = 120;
/// The largest packet asked of the encoder. A 24 kbit/s speech frame is about 60 bytes per 20 ms.
const MAX_PACKET: usize = 1275;

/// A mono decoder that writes 16-bit samples at the rate it was made for, whatever rate the sender encoded at.
pub struct Decoder {
    raw: *mut OpusDecoder,
    rate: u32,
}

// SAFETY: the decoder's state is a private heap block with no thread affinity, reached only through `&mut self`.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(rate: u32) -> Result<Decoder, String> {
        let mut error = 0;
        // SAFETY: libopus checks the rate and channel count and reports a bad one through `error`.
        let raw = unsafe { opus_decoder_create(rate as i32, 1, &mut error) };
        if error != OPUS_OK || raw.is_null() {
            return Err(format!("cannot start the Opus decoder ({error})"));
        }
        Ok(Decoder { raw, rate })
    }

    /// The samples of one packet. A packet libopus refuses is an error, never silence passed off as speech.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<i16>, String> {
        if packet.is_empty() {
            return Err("an empty Opus packet".into());
        }
        let capacity = self.rate as usize * MAX_FRAME_MS / 1000;
        let mut pcm = vec![0i16; capacity];
        // SAFETY: `raw` is live until drop, `packet` is readable for its length, and `pcm` holds `capacity` samples.
        let got = unsafe { opus_decode(&mut *self.raw, packet.as_ptr(), packet.len() as i32, pcm.as_mut_ptr(), capacity as i32, 0) };
        if got < 0 {
            return Err(format!("not an Opus packet ({got})"));
        }
        pcm.truncate(got as usize);
        Ok(pcm)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: made by `opus_decoder_create` and destroyed once.
        unsafe { opus_decoder_destroy(self.raw) }
    }
}

/// A mono speech encoder. Samples go in at any length; whole packets come out.
pub struct Encoder {
    raw: *mut OpusEncoder,
    frame: usize,
    pending: Vec<i16>,
}

// SAFETY: as for `Decoder`.
unsafe impl Send for Encoder {}

impl Encoder {
    /// An encoder for `rate` Hz at `bitrate` bit/s, one packet per `frame_ms`.
    pub fn new(rate: u32, bitrate: i32, frame_ms: u32) -> Result<Encoder, String> {
        let mut error = 0;
        // SAFETY: libopus checks its arguments and reports a bad one through `error`.
        let raw = unsafe { opus_encoder_create(rate as i32, 1, OPUS_APPLICATION_VOIP, &mut error) };
        if error != OPUS_OK || raw.is_null() {
            return Err(format!("cannot start the Opus encoder ({error})"));
        }
        // SAFETY: `raw` is the encoder just made; the request takes one i32.
        let set = unsafe { opus_encoder_ctl!(raw, OPUS_SET_BITRATE_REQUEST, bitrate) };
        let encoder = Encoder { raw, frame: (rate * frame_ms / 1000) as usize, pending: Vec::new() };
        if set != OPUS_OK {
            return Err(format!("the Opus encoder refused {bitrate} bit/s ({set})"));
        }
        Ok(encoder)
    }

    /// Every whole frame `samples` completes, encoded. What is left waits for the next call.
    pub fn push(&mut self, samples: &[i16]) -> Result<Vec<Vec<u8>>, String> {
        self.pending.extend_from_slice(samples);
        let whole = self.pending.len() / self.frame * self.frame;
        let ready: Vec<i16> = self.pending.drain(..whole).collect();
        ready.chunks(self.frame).map(|frame| self.encode(frame)).collect()
    }

    /// The last, partly filled frame, completed with silence. None when nothing waits.
    pub fn flush(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.pending.is_empty() {
            return Ok(None);
        }
        let mut frame = std::mem::take(&mut self.pending);
        frame.resize(self.frame, 0);
        self.encode(&frame).map(Some)
    }

    fn encode(&mut self, frame: &[i16]) -> Result<Vec<u8>, String> {
        let mut packet = vec![0u8; MAX_PACKET];
        // SAFETY: `frame` holds the samples of one frame and `packet` its stated capacity.
        let size = unsafe { opus_encode(self.raw, frame.as_ptr(), frame.len() as i32, packet.as_mut_ptr(), packet.len() as i32) };
        if size < 0 {
            return Err(format!("the Opus encoder failed ({size})"));
        }
        packet.truncate(size as usize);
        Ok(packet)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: made by `opus_encoder_create` and destroyed once.
        unsafe { opus_encoder_destroy(self.raw) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, samples: usize) -> Vec<i16> {
        (0..samples).map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin() * 8000.0) as i16).collect()
    }

    fn rms(pcm: &[i16]) -> f64 {
        (pcm.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / pcm.len() as f64).sqrt()
    }

    #[test]
    fn speech_encoded_at_24k_is_heard_at_16k_with_its_length_and_level() {
        let mut encoder = Encoder::new(24_000, 24_000, 20).unwrap();
        let mut packets = encoder.push(&tone(24_000, 24_000 + 100)).unwrap();
        packets.extend(encoder.flush().unwrap());
        assert_eq!(packets.len(), 51, "one second and a partial frame, 20 ms each");
        let bytes: usize = packets.iter().map(Vec::len).sum();
        assert!(bytes < 6_000, "about 24 kbit/s, got {bytes} bytes for a second");
        let mut decoder = Decoder::new(16_000).unwrap();
        let pcm: Vec<i16> = packets.iter().flat_map(|p| decoder.decode(p).unwrap()).collect();
        assert_eq!(pcm.len(), 51 * 320);
        let level = rms(&pcm[3_200..12_800]);
        assert!((4_000.0..7_500.0).contains(&level), "a tone of amplitude 8000 has rms 5657, got {level}");
    }

    #[test]
    fn a_packet_that_is_not_opus_is_refused() {
        let mut decoder = Decoder::new(16_000).unwrap();
        assert!(decoder.decode(&[]).is_err());
        assert!(decoder.decode(&[0xff]).is_err(), "code 3 without its frame count byte");
    }

    #[test]
    fn a_rate_opus_does_not_know_is_refused() {
        assert!(Decoder::new(44_100).is_err());
        assert!(Encoder::new(44_100, 24_000, 20).is_err());
    }
}
