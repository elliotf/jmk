//! A lighting pattern for both halves of a split, loaded, played and stopped
//! from the computer (see [`LightingPattern`]).
//!
//! Each half says, in its [`PatternState`], which pattern the two halves
//! show and since when, and which pattern it has. The half with the newer
//! state wins and the other takes it, as with the keymap's digest. A half
//! that does not have the pattern its state names pulls it from the other
//! half by its digest, with the keymap's fetch and chunk messages; once it
//! has it, it shows what the state says, from the time the state says. A
//! half asked to play waits for the other half to have the pattern, so that
//! both start together.

use embedded_storage::nor_flash::NorFlash;
use heapless::Vec;
use jmk_core::Millis;
use jmk_proto::{
    Error,
    LightingPattern,
    Response,
};

use super::{
    Device,
    RETRY_MS,
};
use crate::lights::PlayingPattern;
use crate::link::{
    Chunk,
    Link,
    PatternState,
    CHUNK,
};
use crate::pins::Pins;

/// Bytes of the longest pattern as it travels: postcard's encoding.
const PATTERN_BYTES: usize = 128;
/// How far ahead a pattern both halves play starts, so that each is ready.
const LEAD_MS: Millis = 40;
/// How long a half asked to play waits for the other one to have the pattern.
const WAIT_MS: Millis = 500;

/// A pattern this half has, as it travels and by its digest.
pub(super) struct Loaded {
    pattern: LightingPattern,
    bytes: Vec<u8, PATTERN_BYTES>,
    digest: u32,
}

/// A pattern on its way from the other half.
pub(super) struct Pulling {
    digest: u32,
    bytes: Vec<u8, PATTERN_BYTES>,
    asked: Option<Millis>,
}

impl<P: Pins, F: NorFlash> Device<'_, P, F> {
    pub(super) fn load_pattern(&mut self, pattern: LightingPattern) -> Result<Response, Error> {
        // One that would show nothing, or for no time at all.
        if pattern.steps.iter().all(|step| step.ms == 0) {
            return Err(Error::OutOfRange);
        }
        let mut buf = [0u8; PATTERN_BYTES];
        let bytes = postcard::to_slice(&pattern, &mut buf).map_err(|_| Error::OutOfRange)?;
        // 0 means no pattern.
        let digest = crate::storage::crc32(bytes).max(1);
        let bytes = Vec::from_slice(bytes).map_err(|_| Error::OutOfRange)?;
        self.pattern = Some(Loaded { pattern, bytes, digest });
        self.play_asked = None;
        self.change_pattern(digest, None);
        Ok(Response::Ok)
    }

    pub(super) fn play_pattern(&mut self) -> Result<Response, Error> {
        if self.pattern_state.digest == 0 {
            return Err(Error::OutOfRange);
        }
        self.play_asked = Some(self.now);
        self.start_pattern();
        Ok(Response::Ok)
    }

    pub(super) fn stop_pattern(&mut self) -> Result<Response, Error> {
        self.play_asked = None;
        self.change_pattern(self.pattern_state.digest, None);
        Ok(Response::Ok)
    }

    /// A change made on this half: newer than whatever either half had.
    fn change_pattern(&mut self, digest: u32, playing: Option<u32>) {
        let state = &mut self.pattern_state;
        state.generation = state.generation.wrapping_add(1);
        (state.digest, state.playing) = (digest, playing);
        self.show_pattern();
    }

    /// Show what the state says, as far as this half has the pattern.
    fn show_pattern(&mut self) {
        let state = self.pattern_state;
        let loaded = self.pattern.as_ref().filter(|loaded| loaded.digest == state.digest);
        let playing = match (loaded, state.playing) {
            (Some(loaded), Some(start)) => {
                // The start in this half's time: the shared clock now, less
                // how long ago it was by the low 32 bits both have.
                let clock = self.split.clock(self.now, self.leading);
                let ago = (clock as u32).wrapping_sub(start) as i32;
                let started = (clock as i64 - ago as i64).max(0) as Millis;
                Some(PlayingPattern { pattern: loaded.pattern.clone(), started })
            }
            _ => None,
        };
        self.lights.set_pattern(playing);
    }

    /// Start playing what was asked for, once the other half has the
    /// pattern, or has not got it in time, or is not there.
    fn start_pattern(&mut self) {
        let Some(asked) = self.play_asked else { return };
        let digest = self.pattern_state.digest;
        let peer = self.split.peer_pattern(self.now);
        if !peer.is_none_or(|peer| peer.holds == digest) && self.now - asked < WAIT_MS {
            return;
        }
        self.play_asked = None;
        let lead = if peer.is_some() { LEAD_MS } else { 0 };
        let start = self.split.clock(self.now, self.leading) + lead;
        self.change_pattern(digest, Some(start as u32));
    }

    /// Keep the pattern in step with the other half; see the module. `asked`
    /// is a piece the other half asked for, `chunk` one that came for this
    /// half's pull.
    pub(super) fn sync_pattern(&mut self, link: &mut impl Link, asked: Option<(u32, u16)>, chunk: Option<Chunk>) {
        if let (Some((wanted, offset)), Some(loaded)) = (asked, &self.pattern) {
            if loaded.digest == wanted {
                let from = (offset as usize).min(loaded.bytes.len());
                let to = (from + CHUNK).min(loaded.bytes.len());
                self.split.send_chunk(link, offset, loaded.bytes.len() as u16, &loaded.bytes[from..to]);
            }
        }
        if let Some(peer) = self.split.peer_pattern(self.now) {
            let mine = self.pattern_state;
            let ahead = peer.generation.wrapping_sub(mine.generation) as i8;
            let differs = (peer.digest, peer.playing) != (mine.digest, mine.playing);
            // Changes made on both halves at once: the typing half's counts.
            if ahead > 0 || (ahead == 0 && differs && !self.leading) {
                self.pattern_state =
                    PatternState { generation: peer.generation, digest: peer.digest, playing: peer.playing, ..mine };
                self.play_asked = None;
                self.show_pattern();
            }
        }
        self.pull_pattern(link, chunk);
        self.start_pattern();
        self.pattern_state.holds = self.pattern.as_ref().map_or(0, |loaded| loaded.digest);
    }

    /// Pull the pattern the state names, if this half does not have it.
    fn pull_pattern(&mut self, link: &mut impl Link, chunk: Option<Chunk>) {
        let wanted = self.pattern_state.digest;
        if wanted == 0 || self.pattern.as_ref().is_some_and(|loaded| loaded.digest == wanted) {
            self.pulling = None;
            return;
        }
        // The keymap's pull goes first: the chunks do not say whose they are.
        if self.fetch.is_some() {
            return;
        }
        let pulling = match &mut self.pulling {
            Some(pulling) if pulling.digest == wanted => pulling,
            _ => self.pulling.insert(Pulling { digest: wanted, bytes: Vec::new(), asked: None }),
        };
        if let Some(chunk) = chunk.filter(|chunk| chunk.offset as usize == pulling.bytes.len()) {
            if pulling.bytes.extend_from_slice(&chunk.data[..chunk.len as usize]).is_err() {
                self.pulling = None;
                return;
            }
            pulling.asked = None;
            if pulling.bytes.len() >= chunk.total as usize {
                let bytes = core::mem::take(&mut pulling.bytes);
                self.pulling = None;
                // Damaged on the way, it is pulled again from the start.
                let pattern = postcard::from_bytes(&bytes).ok();
                if let Some(pattern) = pattern.filter(|_| crate::storage::crc32(&bytes).max(1) == wanted) {
                    self.pattern = Some(Loaded { pattern, bytes, digest: wanted });
                    self.show_pattern();
                }
                return;
            }
        }
        if pulling.asked.is_none_or(|at| self.now - at >= RETRY_MS) {
            pulling.asked = Some(self.now);
            self.split.send_fetch(link, wanted, pulling.bytes.len() as u16);
        }
    }
}
