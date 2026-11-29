use embedded_storage::nor_flash::NorFlash;
use heapless::Vec;
use jmk_core::{Engine, Millis, MouseKeys, Output, PointingKey};
use jmk_proto::{
    Contact, DeviceMessage, Error, Event, HardwareConfig, Indicators, Info, LightingConfig, MatrixConfig, Mcu, Pin, PointingConfig, PointingStatus, PowerConfig,
    Request, Response, ScanConfig, SensorModel, SensorWiring, SplitConfig, SplitStatus, SplitSync,
    ACTIONS_PER_CHUNK, LAYOUT_KEYS_PER_CHUNK, MACRO_STEPS_PER_CHUNK, MAX_CONTACTS, MAX_HOLD_TAP_PROFILES, MAX_KEYS,
    HOST_SCROLL_MS, MAX_LAYERS, MAX_MACROS, PROTOCOL_VERSION,
};

use crate::config::{Config, MacroError};
use crate::cursor::Cursor;
use crate::lights::{IndicatorLooks, Lights};
use crate::link::{Link, Motion, Own, Post, Remote, Split, CHUNK};
use crate::peer::{self, Peer, Taken};
use crate::pins::{is_usable, Pins, Pull};
use crate::probe::Prober;
use crate::scan::{Change, Scanner};
use crate::storage::Storage;
use crate::sync::{decide, Side, Verdict};

/// How long two halves must say the same before a keymap moves, so that a
/// configurator writing to both is not overtaken.
const SETTLE_MS: Millis = 400;
/// How long to wait for a piece of keymap before asking again.
const RETRY_MS: Millis = 60;
/// A half asked over the cable to watch keys stops when the other half has
/// been gone this long: nobody is listening any more. Longer than a restart
/// of the link takes after a change to the setup.
const PEER_WATCH_MS: Millis = 1000;
/// Time between two [`Event::Scroll`]s. Smooth enough for any screen, and
/// leaves the settings channel room for replies.
const SCROLL_EVENT_MS: Millis = 4;

/// A keymap on its way from the other half.
struct Fetch {
    digest: u32,
    /// Bytes received; they wait in the storage's scratch memory.
    got: usize,
    asked: Option<Millis>,
}

/// What the port tells the configurator about itself.
#[derive(Clone, Copy)]
pub struct Board {
    pub mcu: Mcu,
    pub firmware: (u8, u8, u8),
    pub uid: [u8; 8],
}

enum Mode {
    Typing,
    /// Wiring detection on these pins; normal scanning is off.
    Probing(Prober),
    /// One pin held low for another board to find; normal scanning is off.
    Holding(Pin),
}

/// One keyboard (or one half of a split).
pub struct Device<'a, P, F> {
    board: Board,
    pins: P,
    storage: Storage<F>,
    config: &'a mut Config,
    engine: Engine,
    cursor: Cursor,
    scanner: Scanner,
    lights: Lights,
    split: Split,
    /// A computer is listening to this board (see [`Device::set_host`]).
    host: bool,
    /// The lock keys as the computer last reported them.
    locks: u8,
    /// This half typed on the last pass; see [`Split::leading`].
    leading: bool,
    /// [`Config::shared_digest`], worked out again after a change.
    digest: Option<u32>,
    /// `digest` of what is saved in flash.
    stored_digest: u32,
    /// The user chose this half's keymap for both, or the other half's.
    force: bool,
    take: bool,
    /// The two digests last compared and since when they have been these.
    compared: Option<((u32, u32), Millis)>,
    fetch: Option<Fetch>,
    sync: SplitSync,
    /// The digest and saved state `sync` was worked out for.
    sync_of: Option<(u32, bool)>,
    now: Millis,
    mode: Mode,
    watch_keys: bool,
    /// The active layers the configurator was last told about.
    reported_layers: Option<u32>,
    contacts: Vec<Contact, MAX_CONTACTS>,
    /// Set once by a reboot request: true for the bootloader.
    reboot: Option<bool>,
    /// Requests to and from the other half over the cable.
    peer: Peer,
    /// The other half passed on a request to watch keys: send it key events.
    peer_watch: bool,
    /// Since when the other half is not heard.
    peer_lost: Option<Millis>,
    /// Trackball movement the port reported since the last pass, as the
    /// sensor counts it.
    motion: (i32, i32),
    /// The sensor the port found on the configured pins.
    sensor: Option<SensorModel>,
    /// The balls swap roles; see [`PointingKey::SwapRoles`].
    swapped: bool,
    /// Scrolling keeps to one axis; see [`PointingKey::AxisLock`].
    axis_lock: bool,
    /// Index into [`crate::cursor::SPEEDS`]; see [`PointingKey::Faster`].
    speed: usize,
    /// The trackball keys held on the last pass, one bit per [`PointingKey`].
    pointing_held: u8,
    /// Until when the configurator scrolls for the balls; see
    /// [`Request::HostScroll`].
    host_scroll: Option<Millis>,
    /// Ball movement for the configurator's scrolling not sent yet, and
    /// when the last [`Event::Scroll`] went.
    scrolled: (i32, i32),
    scroll_sent: Millis,
    /// When a key last went down or up, on this half or the other one.
    active_at: Millis,
}

impl<'a, P: Pins, F: NorFlash> Device<'a, P, F> {
    /// Load the saved configuration and set up the pins it names.
    pub fn new(board: Board, mut pins: P, mut storage: Storage<F>, config: &'a mut Config) -> Self {
        storage.load(config);
        // A save from another chip may name pins this one does not have.
        if validate(&config.hardware, &config.more_wiring, &config.lighting, board_pins(&config.indicators, &config.power, config.light_power), config.pointing.sensor, &pins).is_err() {
            config.reset();
        }
        let mut scanner = Scanner::new();
        scanner.configure(&config.hardware, &config.more_wiring, &config.doubles, &config.scan, &mut pins);
        let stored_digest = config.shared_digest();
        // A half first listens for the other one; see `Split::leading`.
        let leading = config.hardware.split == SplitConfig::None;
        Self {
            board,
            pins,
            storage,
            config,
            engine: Engine::new(),
            cursor: {
                let mut cursor = Cursor::new();
                cursor.set_axis_lock(true);
                cursor
            },
            scanner,
            lights: Lights::new(),
            split: Split::new(),
            host: true,
            locks: 0,
            leading,
            digest: Some(stored_digest),
            stored_digest,
            force: false,
            take: false,
            compared: None,
            fetch: None,
            sync: SplitSync::Unknown,
            sync_of: None,
            now: 0,
            mode: Mode::Typing,
            watch_keys: false,
            reported_layers: None,
            contacts: Vec::new(),
            reboot: None,
            peer: Peer::new(),
            peer_watch: false,
            peer_lost: None,
            motion: (0, 0),
            sensor: None,
            swapped: false,
            axis_lock: true,
            speed: crate::cursor::NORMAL_SPEED,
            pointing_held: 0,
            host_scroll: None,
            scrolled: (0, 0),
            scroll_sent: 0,
            active_at: 0,
        }
    }

    /// How long no key has gone down or up, on this half or the other one.
    pub fn idle_ms(&self) -> Millis {
        self.now.saturating_sub(self.active_at)
    }

    /// No key of this board is down.
    pub fn keys_released(&self) -> bool {
        !self.scanner.any_pressed()
    }

    /// How to set the pins so that a key wakes the chip from sleep, if the
    /// wiring allows it; see [`WakePlan`](crate::WakePlan).
    pub fn wake_plan(&self) -> Option<crate::WakePlan> {
        crate::scan::wake_plan(&self.config.hardware, &self.config.more_wiring, &self.config.scan)
    }

    /// Switch off what draws current and keeps doing so while the chip is
    /// off: the light chain's power.
    pub fn before_sleep(&mut self) {
        self.lights.power_off(self.config.light_power, &mut self.pins);
    }

    /// Call before the port's light driver lets go of the old data pin: the
    /// chain there keeps its last colours, so it is sent dark ones first.
    /// Returns whether a picture went out that the port should let the
    /// driver finish (some milliseconds) before it changes the pin.
    pub fn darken_lights(&mut self) -> bool {
        self.lights.darken(&mut self.pins)
    }

    /// The configuration in force, e.g. for the port to set up the split link.
    pub fn hardware(&self) -> &HardwareConfig {
        &self.config.hardware
    }

    /// The lighting in force, for the port to set up the light chain.
    /// How the battery is measured and when to sleep.
    pub fn power(&self) -> &PowerConfig {
        &self.config.power
    }

    pub fn lighting(&self) -> &LightingConfig {
        &self.config.lighting
    }

    /// The trackball in force, for the port to drive the sensor.
    pub fn pointing(&self) -> &PointingConfig {
        &self.config.pointing
    }

    /// Movement the trackball's sensor reported, in its own counts and axes.
    pub fn add_motion(&mut self, x: i32, y: i32) {
        self.motion.0 = self.motion.0.saturating_add(x);
        self.motion.1 = self.motion.1.saturating_add(y);
    }

    /// Whether the computer reads the wheel and the horizontal wheel in
    /// steps of 1/120 of a notch (high-resolution scrolling).
    pub fn set_fine_wheel(&mut self, fine: (bool, bool)) {
        self.cursor.set_fine(fine);
    }

    /// The sensor the port found on the configured pins, if any.
    pub fn set_sensor(&mut self, found: Option<SensorModel>) {
        self.sensor = found;
    }

    /// Tell the device whether a computer is listening to it, e.g. whether
    /// USB is configured. Of two connected halves the one with a computer
    /// types for both. Assumed true until the port says otherwise.
    pub fn set_host(&mut self, present: bool) {
        self.host = present;
        if !present {
            // Nobody is there to scroll for the balls any more.
            self.host_scroll = None;
        }
    }

    /// Tell the device which lock keys are on, as in the keyboard's output
    /// report: bit 0 num lock, 1 caps lock, 2 scroll lock.
    pub fn set_locks(&mut self, locks: u8) {
        self.locks = locks;
    }

    /// Call every millisecond. Each call does a bounded amount of work.
    /// `link` leads to the other half; pass `&mut ()` if there is none.
    pub fn poll(&mut self, now: Millis, out: &mut impl Output, link: &mut impl Link, mut event: impl FnMut(Event)) {
        self.now = now;
        if self.host_scroll.is_some_and(|until| now >= until) {
            // The configurator stopped asking: the wheel takes over again.
            self.host_scroll = None;
        }
        if self.host_scroll.is_none() {
            self.scrolled = (0, 0);
        }
        let host_scrolls = self.host_scroll.is_some();
        let Self { scanner, config, engine, cursor, pins, watch_keys, reported_layers, split, lights, leading, digest, peer_watch, active_at, swapped, axis_lock, speed, pointing_held, scrolled, scroll_sent, .. } = self;
        // This board's trackball, with its axes as the user sees them.
        let ball = {
            let (x, y) = core::mem::take(&mut self.motion);
            let pointing = &config.pointing;
            let (x, y) = if pointing.swap_xy { (y, x) } else { (x, y) };
            let x = if pointing.invert_x { -x } else { x };
            let y = if pointing.invert_y { -y } else { y };
            Motion { x: x.clamp(i16::MIN as i32, i16::MAX as i32) as i16, y: y.clamp(i16::MIN as i32, i16::MAX as i32) as i16, scroll: pointing.scroll, counts: pointing.scroll_counts }
        };
        let (stored_digest, force) = (self.stored_digest, self.force);
        let (host, uid) = (self.host, self.board.uid);
        // What the indicator lights go by; on the half that does not type,
        // what the other one says.
        let shows = (engine.active_layers(&**config) as u8, self.locks);
        let shown = if *leading { shows } else { split.shows() };
        let looks = IndicatorLooks { indicators: &config.indicators, levels: &config.indicator_levels, layer_colors: &config.layer_colors };
        lights.tick(&config.lighting, looks, config.light_power, shown, now, split.clock(now, *leading), pins);
        let prober = match &mut self.mode {
            Mode::Probing(prober) => prober,
            Mode::Holding(_) => return,
            Mode::Typing => {
                let config: &Config = config;
                let hardware = &config.hardware;
                let offset = hardware.split.offset();
                let mut changes: Vec<Change, 16> = Vec::new();
                // More than 16 changes in one millisecond wait for the next
                // scan; by hand this is unreachable.
                scanner.scan(hardware, &config.more_wiring, pins, |change| {
                    let _ = changes.push(change);
                });

                // While the other half types, this one only reports its keys
                // and lights up for those of both.
                let leads = *leading;
                let watch_peer = *peer_watch;
                let mut for_peer: Vec<Event, 16> = Vec::new();
                let mut key = |pos: usize, pressed: bool, own: bool| {
                    if pos >= MAX_KEYS {
                        return;
                    }
                    let pos = pos as u16;
                    *active_at = now;
                    if pressed {
                        lights.key_pressed(&config.lighting, &config.layout, &config.key_parts, pos, now);
                    }
                    if leads {
                        engine.key_event(config, out, pos, pressed, now);
                    }
                    if *watch_keys && (own || leads) {
                        event(Event::Key { pos, pressed });
                    }
                    if watch_peer && own {
                        let _ = for_peer.push(Event::Key { pos, pressed });
                    }
                };
                let is_half = hardware.split != SplitConfig::None;
                let mut post = Post::default();
                let mut balls: Vec<Motion, 9> = Vec::new();
                if (ball.x, ball.y) != (0, 0) {
                    let _ = balls.push(ball);
                }
                for change in changes {
                    match change {
                        Change::Key { pos, pressed } => {
                            split.set_local(pos, pressed);
                            key(offset + pos as usize, pressed, true);
                        }
                        Change::Tap(pos) => {
                            if is_half {
                                split.send_tap(link, pos);
                            }
                            key(offset + pos as usize, true, true);
                            key(offset + pos as usize, false, true);
                        }
                    }
                }
                if is_half {
                    let local = hardware.local_positions(&config.more_wiring);
                    // The first half's positions come first in the keymap.
                    let first = offset == 0;
                    let theirs = if first { local } else { 0 };
                    let now_digest = *digest.get_or_insert_with(|| config.shared_digest());
                    let about = Side {
                        // Without a computer nobody can save what is unsaved
                        // here: this half counts with what it has in flash.
                        digest: if host { now_digest } else { stored_digest },
                        base: config.base,
                        revision: config.revision,
                        clean: !host || now_digest == stored_digest,
                        force,
                    };
                    let two_wires = matches!(hardware.split.link(), Some(jmk_proto::LinkConfig::Uart { .. }));
                    let battery = pins.battery(&config.power.battery);
                    let own = Own { host, first, positions: local, uid, about, shows, two_wires, battery };
                    post = split.tick(now, link, own, |remote| match remote {
                        Remote::Key { pos, pressed } => key(theirs + pos as usize, pressed, false),
                        Remote::Tap(pos) => {
                            key(theirs + pos as usize, true, false);
                            key(theirs + pos as usize, false, false);
                        }
                        Remote::Motion(motion) => {
                            let _ = balls.push(motion);
                        }
                    });
                    pins.other_battery(split.peer_battery(now));
                    let now_leads = split.leading(now, host, first);
                    if now_leads != leads {
                        // Hand over cleanly: nothing stays held on the half
                        // that stops, and the one that starts hears afresh
                        // what the other holds.
                        engine.reset(out);
                        split.forget_remote();
                        *leading = now_leads;
                    }
                } else {
                    *leading = true;
                }
                if engine.next_deadline(config).is_some_and(|deadline| now >= deadline) {
                    engine.tick(config, out, now);
                }
                let keys = engine.mouse_keys();
                // The trackball keys that act once per press.
                let pressed = keys.pointing & !*pointing_held;
                *pointing_held = keys.pointing;
                let now_pressed = |key: PointingKey| pressed & key.bit() != 0;
                if now_pressed(PointingKey::SwapRoles) {
                    *swapped = !*swapped;
                }
                if now_pressed(PointingKey::AxisLock) {
                    *axis_lock = !*axis_lock;
                    cursor.set_axis_lock(*axis_lock);
                }
                if now_pressed(PointingKey::Faster) {
                    *speed = (*speed + 1).min(crate::cursor::SPEEDS.len() - 1);
                }
                if now_pressed(PointingKey::Slower) {
                    *speed = speed.saturating_sub(1);
                }
                for motion in balls {
                    if *leading {
                        let to_host = if host_scrolls { Some(&mut *scrolled) } else { None };
                        move_cursor(cursor, motion, keys, *swapped, crate::cursor::SPEEDS[*speed], to_host);
                    } else if is_half {
                        // The other half types and moves the pointer.
                        split.add_motion(motion.x as i32, motion.y as i32, motion.scroll, motion.counts);
                    }
                }
                cursor.tick(keys, now, out);
                if *scrolled != (0, 0) && now - *scroll_sent >= SCROLL_EVENT_MS {
                    let x = scrolled.0.clamp(i16::MIN as i32, i16::MAX as i32);
                    let y = scrolled.1.clamp(i16::MIN as i32, i16::MAX as i32);
                    *scrolled = (scrolled.0 - x, scrolled.1 - y);
                    *scroll_sent = now;
                    event(Event::Scroll { x: x as i16, y: y as i16 });
                }
                // Tell a watching configurator which layer each press used
                // and which layers are on, so it can show what a key did.
                let resolved = engine.take_resolved();
                if *watch_keys {
                    for key in resolved {
                        event(Event::Resolved { pos: key.pos, layer: key.layer });
                    }
                    let layers = engine.active_layers(config);
                    if *reported_layers != Some(layers) {
                        *reported_layers = Some(layers);
                        event(Event::Layers(layers));
                    }
                }
                if is_half {
                    let parts = core::mem::take(&mut post.parts);
                    self.sync_keymap(now, out, link, post);
                    self.talk_to_peer(now, out, link, parts, for_peer, &mut event);
                }
                return;
            }
        };
        if let Some(contacts) = prober.step(pins) {
            if contacts != self.contacts {
                self.contacts = contacts.clone();
                event(Event::Probe(contacts));
            }
        }
    }

    /// Serve requests from the other half and pass on what it sends back;
    /// see [`crate::peer`].
    fn talk_to_peer(
        &mut self,
        now: Millis,
        out: &mut impl Output,
        link: &mut impl Link,
        parts: Vec<peer::Part, 8>,
        events: Vec<Event, 16>,
        event: &mut impl FnMut(Event),
    ) {
        let connected = self.split.connected(now);
        if connected {
            self.peer_lost = None;
        } else if now - *self.peer_lost.get_or_insert(now) >= PEER_WATCH_MS {
            self.peer_watch = false;
            self.peer.forget_events();
        }
        for part in &parts {
            match self.peer.take(now, part) {
                Taken::Nothing => {}
                Taken::Request(id, bytes) => {
                    let answer = self.serve(&bytes, out);
                    self.peer.answer(now, id, answer);
                }
                Taken::Message(bytes) => event(Event::Peer(bytes)),
            }
        }
        if self.peer.given_up(now, connected) {
            event(Event::Peer(encode(&DeviceMessage::Response(Response::Error(Error::NotConnected)))));
        }
        if self.peer_watch {
            for each in events {
                self.peer.event(&encode(&DeviceMessage::Event(each)));
            }
        }
        self.peer.send(now, &mut self.split, link);
    }

    /// Handle a request that came over the cable; returns the answer as it
    /// would go over USB.
    fn serve(&mut self, bytes: &[u8], out: &mut impl Output) -> peer::Message {
        let response = match postcard::from_bytes::<Request>(bytes) {
            Err(_) => Response::Error(Error::Malformed),
            // Watching for the other half, not for a computer on this one.
            Ok(Request::WatchKeys(on)) => {
                self.peer_watch = on;
                Response::Ok
            }
            // Both would stop this half talking over the cable, and the
            // bootloader waits for a USB cable this half may not have.
            // Scrolling for the balls happens on the half that types, and
            // its events only reach the computer from there.
            Ok(Request::StartProbe(_) | Request::HoldLow(Some(_)) | Request::Reboot { bootloader: true } | Request::Peer(_) | Request::HostScroll(_) | Request::FindSensors) => {
                Response::Error(Error::Unsupported)
            }
            Ok(request) => self.handle(request, out),
        };
        encode(&DeviceMessage::Response(response))
    }

    /// Bring the two halves' keymaps together; see [`crate::sync`].
    fn sync_keymap(&mut self, now: Millis, out: &mut impl Output, link: &mut impl Link, post: Post) {
        let live = *self.digest.get_or_insert_with(|| self.config.shared_digest());
        let saved = live == self.stored_digest;
        // A half that no computer listens to counts with what it has saved.
        // Changes made on it and never saved give way once the other half
        // needs the saved keymap or brings a newer one.
        let (digest, clean) = if self.host { (live, saved) } else { (self.stored_digest, true) };
        if let Some((wanted, offset)) = post.fetch {
            if !saved && clean && wanted == digest {
                self.engine.reset(out);
                self.storage.load(self.config);
                self.digest = None;
            } else if clean && wanted == digest {
                let mut data = [0u8; CHUNK];
                let (len, total) = self.config.shared_chunk(offset as usize, &mut data);
                self.split.send_chunk(link, offset, total as u16, &data[..len]);
            }
        }
        let Some(peer) = self.split.peer(now) else {
            self.compared = None;
            self.fetch = None;
            self.sync = SplitSync::Unknown;
            return;
        };
        let me = Side { digest, base: self.config.base, revision: self.config.revision, clean, force: self.force };
        self.sync_of = Some((live, saved));
        let pair = (digest, peer.digest);
        let since = match self.compared {
            Some((compared, since)) if compared == pair => since,
            _ => now,
        };
        self.compared = Some((pair, since));
        let settled = now - since >= SETTLE_MS && clean && peer.clean;
        let mut verdict = decide(&me, &peer);
        if self.take && verdict != Verdict::Same {
            verdict = Verdict::Fetch;
        }
        if verdict != Verdict::Fetch {
            self.fetch = None;
        }
        self.sync = match verdict {
            Verdict::Same => {
                self.force = false;
                self.take = false;
                if settled {
                    // Remember the agreement, so a later change on one half
                    // is known to be the newer keymap.
                    let revision = me.revision.max(peer.revision);
                    if saved && (self.config.base != Some(digest) || self.config.revision != revision) {
                        self.config.base = Some(digest);
                        self.config.revision = revision;
                        let _ = self.storage.save(self.config);
                    }
                }
                SplitSync::Same
            }
            Verdict::Fetch if settled => {
                self.fetch_from(now, out, link, peer, post);
                SplitSync::Behind
            }
            Verdict::Offer if settled => SplitSync::Ahead,
            Verdict::Conflict if settled => SplitSync::Conflict,
            _ => SplitSync::Unknown,
        };
    }

    /// Take the next piece of the other half's keymap, and the keymap into
    /// use once it is complete.
    fn fetch_from(&mut self, now: Millis, out: &mut impl Output, link: &mut impl Link, peer: Side, post: Post) {
        let fetch = match &mut self.fetch {
            Some(fetch) if fetch.digest == peer.digest => fetch,
            _ => self.fetch.insert(Fetch { digest: peer.digest, got: 0, asked: None }),
        };
        let scratch = self.storage.scratch();
        let mut total = None;
        if let Some(chunk) = post.chunk.filter(|chunk| chunk.offset as usize == fetch.got) {
            let (len, whole) = (chunk.len as usize, chunk.total as usize);
            if whole > scratch.len() || fetch.got + len > whole || len == 0 {
                self.fetch = None;
                return;
            }
            scratch[fetch.got..fetch.got + len].copy_from_slice(&chunk.data[..len]);
            fetch.got += len;
            fetch.asked = None;
            total = Some(whole);
        }
        if total != Some(fetch.got) {
            if fetch.asked.is_none_or(|at| now - at >= RETRY_MS) {
                fetch.asked = Some(now);
                let (digest, offset) = (fetch.digest, fetch.got as u16);
                self.split.send_fetch(link, digest, offset);
            }
            return;
        }
        let Some(Fetch { digest, got, .. }) = self.fetch.take() else { return };
        self.engine.reset(out);
        let taken = self.config.set_shared(&self.storage.scratch()[..got]).is_some();
        if taken && self.config.shared_digest() == digest {
            self.config.revision = peer.revision;
            self.config.base = Some(digest);
            if self.storage.save(self.config).is_ok() {
                self.stored_digest = digest;
            }
        } else {
            // Damaged on the way: back to what was saved, and ask again.
            self.storage.load(self.config);
        }
        self.digest = None;
        self.take = false;
    }

    /// Call once the port's drivers for the lights and the cable follow a
    /// changed [`lighting`](Self::lighting) pin or split link: a pin they
    /// let go of may be wired to a key now, and letting go undid its setup.
    pub fn claim_pins(&mut self) {
        self.pins.reclaim();
        crate::scan::idle_pins(&self.config.hardware, &self.config.more_wiring, &mut self.pins);
    }

    /// Pending reboot request, if any: `Some(true)` for the bootloader.
    pub fn take_reboot(&mut self) -> Option<bool> {
        self.reboot.take()
    }

    pub fn handle(&mut self, request: Request, out: &mut impl Output) -> Response {
        match self.try_handle(request, out) {
            Ok(response) => response,
            Err(error) => Response::Error(error),
        }
    }

    fn try_handle(&mut self, request: Request, out: &mut impl Output) -> Result<Response, Error> {
        // Any request may change the keymap; work its digest out again.
        self.digest = None;
        match request {
            Request::GetInfo => Ok(Response::Info(Info {
                protocol: PROTOCOL_VERSION,
                firmware: self.board.firmware,
                mcu: self.board.mcu,
                usable_pins: self.pins.usable(),
                max_keys: MAX_KEYS as u16,
                max_layers: MAX_LAYERS as u8,
                uid: self.board.uid,
            })),
            Request::GetHardware => Ok(Response::Hardware(self.config.hardware.clone())),
            Request::Peer(bytes) => {
                if self.config.hardware.split == SplitConfig::None {
                    return Err(Error::Unsupported);
                }
                if !self.split.connected(self.now) {
                    return Err(Error::NotConnected);
                }
                self.peer.ask(self.now, bytes);
                Ok(Response::Ok)
            }
            Request::SetHardware(hardware) => {
                validate(&hardware, &self.config.more_wiring, &self.config.lighting, board_pins(&self.config.indicators, &self.config.power, self.config.light_power), self.config.pointing.sensor, &self.pins)?;
                self.stop_probe();
                self.release_matrix_pins();
                self.config.hardware = hardware;
                // They were counted in the old wiring's positions.
                self.config.doubles.clear();
                self.restart_scanning(out);
                Ok(Response::Ok)
            }
            Request::GetMoreWiring => Ok(Response::MoreWiring(self.config.more_wiring.clone())),
            Request::SetMoreWiring(more) => {
                if more.iter().any(|part| *part == MatrixConfig::None) {
                    return Err(Error::OutOfRange);
                }
                validate(&self.config.hardware, &more, &self.config.lighting, board_pins(&self.config.indicators, &self.config.power, self.config.light_power), self.config.pointing.sensor, &self.pins)?;
                self.stop_probe();
                self.release_matrix_pins();
                self.config.more_wiring = more;
                self.config.doubles.clear();
                self.restart_scanning(out);
                Ok(Response::Ok)
            }
            Request::GetDoubles => Ok(Response::Doubles(self.config.doubles.clone())),
            Request::SetDoubles(doubles) => {
                let switches = self.config.hardware.switch_count(&self.config.more_wiring);
                if doubles.iter().any(|pos| *pos as usize >= switches) {
                    return Err(Error::OutOfRange);
                }
                self.stop_probe();
                self.release_matrix_pins();
                self.config.doubles = doubles;
                self.restart_scanning(out);
                Ok(Response::Ok)
            }
            Request::GetScan => Ok(Response::Scan(self.config.scan.clone())),
            Request::GetPower => Ok(Response::Power(self.config.power.clone())),
            Request::SetPower(power) => {
                if power.sleep_after_min > PowerConfig::MAX_SLEEP_AFTER_MIN {
                    return Err(Error::OutOfRange);
                }
                if !self.pins.supports_battery(&power.battery) {
                    return Err(Error::Unsupported);
                }
                let board = board_pins(&self.config.indicators, &power, self.config.light_power);
                validate(&self.config.hardware, &self.config.more_wiring, &self.config.lighting, board, self.config.pointing.sensor, &self.pins)?;
                self.config.power = power;
                Ok(Response::Ok)
            }
            Request::GetLightPower => Ok(Response::LightPower(self.config.light_power)),
            Request::SetLightPower(pin) => {
                let board = board_pins(&self.config.indicators, &self.config.power, pin);
                validate(&self.config.hardware, &self.config.more_wiring, &self.config.lighting, board, self.config.pointing.sensor, &self.pins)?;
                if let Some(old) = self.config.light_power.filter(|old| Some(*old) != pin) {
                    // Let the old pin go, so the chain loses its power.
                    self.pins.input(old, crate::pins::Pull::None);
                }
                self.config.light_power = pin;
                self.lights.changed();
                Ok(Response::Ok)
            }
            Request::GetPointing => Ok(Response::Pointing(PointingStatus { config: self.config.pointing.clone(), found: self.sensor })),
            Request::SetPointing(pointing) => {
                if !crate::storage::pointing_fits(&pointing) {
                    return Err(Error::OutOfRange);
                }
                let config = &self.config;
                validate(&config.hardware, &config.more_wiring, &config.lighting, board_pins(&config.indicators, &config.power, config.light_power), pointing.sensor, &self.pins)?;
                if pointing.sensor != self.config.pointing.sensor {
                    // Found again once the port has set the sensor up.
                    self.sensor = None;
                }
                self.config.pointing = pointing;
                Ok(Response::Ok)
            }
            Request::HostScroll(on) => {
                self.host_scroll = on.then_some(self.now + HOST_SCROLL_MS);
                Ok(Response::Ok)
            }
            Request::SetScan(scan) => {
                let ascending = scan.inverted.windows(2).all(|pair| pair[0] < pair[1]);
                let fits = scan.inverted.last().is_none_or(|pos| (*pos as usize) < MAX_KEYS);
                if !ascending || !fits || scan.settle_us > ScanConfig::MAX_SETTLE_US {
                    return Err(Error::OutOfRange);
                }
                if scan == self.config.scan {
                    return Ok(Response::Ok);
                }
                self.stop_probe();
                self.release_matrix_pins();
                self.config.scan = scan;
                // Keys are read afresh, so start over with the other half
                // too: it must not keep keys this half reported held.
                self.restart_scanning(out);
                Ok(Response::Ok)
            }
            Request::GetLayerCount => Ok(Response::LayerCount(self.config.layer_count)),
            Request::SetLayerCount(count) => {
                if count == 0 || count as usize > MAX_LAYERS {
                    return Err(Error::OutOfRange);
                }
                self.config.layer_count = count;
                self.engine.reset(out);
                Ok(Response::Ok)
            }
            Request::GetActions { layer, pos } => {
                let layer = self.config.actions.get(layer as usize).ok_or(Error::OutOfRange)?;
                let from = layer.get(pos as usize..).ok_or(Error::OutOfRange)?;
                Ok(Response::Actions(from.iter().take(ACTIONS_PER_CHUNK).copied().collect()))
            }
            Request::SetActions { layer, pos, actions } => {
                let layer = self.config.actions.get_mut(layer as usize).ok_or(Error::OutOfRange)?;
                let end = pos as usize + actions.len();
                let target = layer.get_mut(pos as usize..end).ok_or(Error::OutOfRange)?;
                target.copy_from_slice(&actions);
                Ok(Response::Ok)
            }
            Request::GetHoldTapProfiles => {
                Ok(Response::HoldTapProfiles(self.config.profiles.iter().copied().collect()))
            }
            Request::SetHoldTapProfile { index, profile } => {
                if index as usize >= MAX_HOLD_TAP_PROFILES {
                    return Err(Error::OutOfRange);
                }
                self.config.profiles[index as usize] = profile;
                Ok(Response::Ok)
            }
            Request::GetCombos => Ok(Response::Combos(self.config.combos.clone())),
            Request::SetCombos(combos) => {
                // Held combo keys refer to combos by index.
                self.engine.reset(out);
                self.config.combo_options.truncate(combos.len());
                self.config.combos = combos;
                Ok(Response::Ok)
            }
            Request::GetComboOptions => Ok(Response::ComboOptions(self.config.combo_options.clone())),
            Request::SetComboOptions(options) => {
                if options.len() > self.config.combos.len() {
                    return Err(Error::OutOfRange);
                }
                self.engine.reset(out);
                self.config.combo_options = options;
                Ok(Response::Ok)
            }
            Request::GetMacro { index, start } => {
                let steps = jmk_core::Keymap::macro_steps(&*self.config, index);
                if index as usize >= MAX_MACROS || start as usize > steps.len() {
                    return Err(Error::OutOfRange);
                }
                let chunk = steps[start as usize..].iter().take(MACRO_STEPS_PER_CHUNK).copied().collect();
                Ok(Response::Macro { total: steps.len() as u16, steps: chunk })
            }
            Request::SetMacro { index, start, steps } => {
                // A macro being played must not change underneath the engine.
                self.engine.reset(out);
                match self.config.set_macro(index as usize, start as usize, &steps) {
                    Ok(()) => Ok(Response::Ok),
                    Err(MacroError::OutOfRange) => Err(Error::OutOfRange),
                    Err(MacroError::Full) => Err(Error::Full),
                }
            }
            Request::GetMeta => Ok(Response::Meta(self.config.meta.clone())),
            Request::SetMeta(meta) => {
                self.config.meta = meta;
                Ok(Response::Ok)
            }
            Request::GetLayout { start } => {
                let layout = &self.config.layout;
                let from = layout.get(start as usize..).ok_or(Error::OutOfRange)?;
                let keys = from.iter().take(LAYOUT_KEYS_PER_CHUNK).copied().collect();
                Ok(Response::Layout { total: layout.len() as u16, keys })
            }
            Request::SetLayout { start, keys } => {
                let layout = &mut self.config.layout;
                if start as usize > layout.len() {
                    return Err(Error::OutOfRange);
                }
                layout.truncate(start as usize);
                layout.extend_from_slice(&keys).map_err(|_| Error::TooManyKeys)?;
                // The keys from `start` on are new; a second rectangle belonged to the old ones.
                self.config.key_parts.retain(|part| u16::from(part.key) < start);
                Ok(Response::Ok)
            }
            Request::GetKeyParts => Ok(Response::KeyParts(self.config.key_parts.clone())),
            Request::SetKeyParts(parts) => {
                if !crate::config::parts_fit(&parts, self.config.layout.len()) {
                    return Err(Error::OutOfRange);
                }
                self.config.key_parts = parts;
                Ok(Response::Ok)
            }
            Request::GetBattery => {
                let this = self.pins.battery(&self.config.power.battery);
                let other = if self.config.hardware.split == SplitConfig::None { None } else { self.split.peer_battery(self.now) };
                Ok(Response::Battery { this, other })
            }
            Request::GetSplitStatus => {
                let digest = *self.digest.get_or_insert_with(|| self.config.shared_digest());
                Ok(Response::SplitStatus(SplitStatus {
                    connected: self.split.connected(self.now),
                    remote_positions: self.split.remote_positions() as u16,
                    leading: self.leading,
                    // A change made since the last pass has not been compared yet.
                    sync: if self.sync_of == Some((digest, digest == self.stored_digest)) { self.sync } else { SplitSync::Unknown },
                    peer_uid: self.split.peer_uid(),
                    revision: self.config.revision,
                    peer_revision: self.split.peer(self.now).map_or(0, |peer| peer.revision),
                    digest,
                    base: self.config.base,
                }))
            }
            Request::Save => {
                // A keymap on its way in waits in the memory a save uses.
                self.fetch = None;
                let digest = self.config.shared_digest();
                let changed = digest != self.stored_digest;
                if changed {
                    self.config.revision += 1;
                }
                if self.storage.save(self.config).is_err() {
                    self.config.revision -= changed as u32;
                    return Err(Error::Storage);
                }
                self.stored_digest = digest;
                Ok(Response::Ok)
            }
            Request::ResolveSplit { keep_this } => {
                if self.config.hardware.split == SplitConfig::None {
                    return Err(Error::Unsupported);
                }
                self.force = keep_this;
                self.take = !keep_this;
                Ok(Response::Ok)
            }
            Request::SplitAgreed { digest, revision } => {
                let mine = self.config.shared_digest();
                if mine != digest {
                    return Err(Error::OutOfRange);
                }
                if self.config.base != Some(digest) || self.config.revision < revision {
                    self.config.base = Some(digest);
                    self.config.revision = self.config.revision.max(revision);
                    if mine == self.stored_digest {
                        self.storage.save(self.config).map_err(|_| Error::Storage)?;
                    }
                }
                Ok(Response::Ok)
            }
            Request::FactoryReset => {
                self.lights.identify(None);
                self.stop_probe();
                self.release_matrix_pins();
                self.release_plain_light();
                self.config.reset();
                self.restart_scanning(out);
                self.storage.erase().map_err(|_| Error::Storage)?;
                self.stored_digest = self.config.shared_digest();
                (self.force, self.take) = (false, false);
                Ok(Response::Ok)
            }
            Request::WatchKeys(on) => {
                self.watch_keys = on;
                // Report the layers afresh to whoever starts watching.
                self.reported_layers = None;
                Ok(Response::Ok)
            }
            Request::StartProbe(candidates) => {
                self.check_free(candidates.iter().copied())?;
                self.stop_probe();
                self.release_matrix_pins();
                self.engine.reset(out);
                self.contacts.clear();
                self.mode = Mode::Probing(Prober::new(candidates));
                Ok(Response::Ok)
            }
            Request::StopProbe => {
                self.stop_probe();
                self.restart_scanning(out);
                Ok(Response::Ok)
            }
            Request::Reboot { bootloader } => {
                self.reboot = Some(bootloader);
                Ok(Response::Ok)
            }
            Request::HoldLow(None) => {
                if matches!(self.mode, Mode::Holding(_)) {
                    self.stop_probe();
                    self.restart_scanning(out);
                }
                Ok(Response::Ok)
            }
            Request::FindSensors => {
                let Some(rule) = self.pins.i2c_pins() else { return Err(Error::Unsupported) };
                if !matches!(self.mode, Mode::Typing) {
                    return Err(Error::Unsupported);
                }
                let free = self.free_pins();
                Ok(Response::Sensors(crate::i2c::find(&mut self.pins, free, rule)))
            }
            Request::HoldLow(Some(pin)) => {
                self.check_free([pin].into_iter())?;
                self.stop_probe();
                self.release_matrix_pins();
                self.engine.reset(out);
                self.pins.drive_low(pin);
                self.mode = Mode::Holding(pin);
                Ok(Response::Ok)
            }
            // `jmk_embassy::run` answers this itself, from its log. It only gets here
            // without one: in the simulator, or passed on over the split cable.
            Request::WatchLog(_) => Err(Error::Unsupported),
            Request::GetLighting => Ok(Response::Lighting(self.config.lighting.clone())),
            Request::SetLighting(lighting) => {
                validate(&self.config.hardware, &self.config.more_wiring, &lighting, board_pins(&self.config.indicators, &self.config.power, self.config.light_power), self.config.pointing.sensor, &self.pins)?;
                self.config.lighting = lighting;
                self.lights.changed();
                Ok(Response::Ok)
            }
            Request::IdentifyLed(led) => {
                if led.is_some_and(|led| led as usize >= self.config.lighting.leds.len()) {
                    return Err(Error::OutOfRange);
                }
                self.lights.identify(led);
                Ok(Response::Ok)
            }
            Request::GetLayersWith => Ok(Response::LayersWith(self.config.layers_with)),
            Request::SetLayersWith(with) => {
                self.engine.reset(out);
                self.config.layers_with = with;
                Ok(Response::Ok)
            }
            Request::GetIndicators => Ok(Response::Indicators(self.config.indicators.clone())),
            Request::SetIndicators(indicators) => {
                validate(&self.config.hardware, &self.config.more_wiring, &self.config.lighting, board_pins(&indicators, &self.config.power, self.config.light_power), self.config.pointing.sensor, &self.pins)?;
                self.release_plain_light();
                self.config.indicators = indicators;
                self.lights.changed();
                Ok(Response::Ok)
            }
            Request::GetIndicatorLevels => Ok(Response::IndicatorLevels(self.config.indicator_levels.clone())),
            Request::SetIndicatorLevels(levels) => {
                self.config.indicator_levels = levels;
                self.lights.changed();
                Ok(Response::Ok)
            }
            Request::GetLayerColors => Ok(Response::LayerColors(self.config.layer_colors.iter().copied().collect())),
            Request::SetLayerColors(colors) => {
                // Layers not mentioned go back to having no colour.
                self.config.layer_colors = [0; MAX_LAYERS];
                self.config.layer_colors[..colors.len()].copy_from_slice(&colors);
                Ok(Response::Ok)
            }
            Request::GetMacroName { index } => match self.config.macro_names.get(index as usize) {
                Some(name) => Ok(Response::MacroName(name.clone())),
                None => Err(Error::OutOfRange),
            },
            Request::GetLetterRows => Ok(Response::LetterRows(self.config.letter_rows.clone())),
            Request::SetLetterRows(rows) => {
                self.config.letter_rows = rows;
                Ok(Response::Ok)
            }
            Request::SetMacroName { index, name } => match self.config.macro_names.get_mut(index as usize) {
                Some(slot) => {
                    *slot = name;
                    Ok(Response::Ok)
                }
                None => Err(Error::OutOfRange),
            },
        }
    }

    fn release_plain_light(&mut self) {
        if let Some(pin) = self.config.indicators.pin {
            self.pins.input(pin, Pull::None);
        }
    }

    /// Pins that are not used in the configuration, one bit per pin.
    fn free_pins(&self) -> u64 {
        let config = &self.config;
        let used = config.hardware.used_pins(&config.more_wiring)
            .chain(config.hardware.reserved_pins.iter().copied())
            .chain(config.lighting.pin)
            .chain(board_pins(&config.indicators, &config.power, config.light_power))
            .chain(config.pointing.sensor.into_iter().flat_map(|wiring| wiring.pins()));
        used.fold(self.pins.usable(), |free, pin| free & !1u64.checked_shl(pin as u32).unwrap_or(0))
    }

    /// Pins the user wants to probe must be free: not reserved, not a
    /// light's and not the trackball's.
    fn check_free(&self, wanted: impl Iterator<Item = Pin> + Clone) -> Result<(), Error> {
        let lights = [self.config.lighting.pin, self.config.indicators.pin].into_iter().flatten();
        let sensor = self.config.pointing.sensor.into_iter().flat_map(|wiring| wiring.pins());
        if let Some(pin) = lights.chain(sensor).find(|pin| wanted.clone().any(|w| w == *pin)) {
            return Err(Error::ReservedPin(pin));
        }
        check_pins(wanted, &self.config.hardware.reserved_pins, &self.pins)
    }

    fn stop_probe(&mut self) {
        match core::mem::replace(&mut self.mode, Mode::Typing) {
            Mode::Probing(prober) => {
                for pin in prober.candidates() {
                    self.pins.input(*pin, Pull::None);
                }
            }
            Mode::Holding(pin) => self.pins.input(pin, Pull::None),
            Mode::Typing => {}
        }
    }

    fn release_matrix_pins(&mut self) {
        // The link pins belong to the port's serial driver, not to us.
        let hardware = &self.config.hardware;
        let switches = hardware.wiring(&self.config.more_wiring).flat_map(MatrixConfig::pins);
        for pin in switches.chain(hardware.encoders.iter().flat_map(|e| [e.a, e.b])) {
            self.pins.input(pin, Pull::None);
        }
    }

    fn restart_scanning(&mut self, out: &mut impl Output) {
        self.engine.reset(out);
        self.split = Split::new();
        // A half first listens for the other one; see `Split::leading`.
        self.leading = self.config.hardware.split == SplitConfig::None;
        self.compared = None;
        self.fetch = None;
        self.sync = SplitSync::Unknown;
        self.scanner.configure(&self.config.hardware, &self.config.more_wiring, &self.config.doubles, &self.config.scan, &mut self.pins);
    }
}

/// Hand a ball's movement to the pointer or the wheel. A ball scrolls when
/// its settings say so, the other way round while the balls are swapped,
/// and always while a scroll key is held. Scrolling goes to `to_host`
/// instead of the wheel while the configurator scrolls.
fn move_cursor(cursor: &mut Cursor, motion: Motion, keys: MouseKeys, swapped: bool, speed: u16, to_host: Option<&mut (i32, i32)>) {
    let held = |key: PointingKey| keys.pointing & key.bit() != 0;
    let (x, y) = (motion.x as i32, motion.y as i32);
    if motion.scroll != swapped || held(PointingKey::Scroll) {
        match to_host {
            Some(sum) => *sum = (sum.0.saturating_add(x), sum.1.saturating_add(y)),
            None => cursor.scroll(x, y, motion.counts),
        }
    } else {
        cursor.point(x, y, speed, held(PointingKey::Slow));
    }
}

/// A message as it goes over USB, for the other half. One too long for that
/// becomes an error.
fn encode(message: &DeviceMessage) -> peer::Message {
    let mut buf = [0u8; jmk_proto::MAX_PEER_MESSAGE];
    match postcard::to_slice(message, &mut buf) {
        Ok(bytes) => bytes.iter().copied().collect(),
        Err(_) => encode(&DeviceMessage::Response(Response::Error(Error::Full))),
    }
}

/// `board` are the pins of the board's own parts: the plain light and the
/// battery measurement; they may be reserved pins. `sensor` is the
/// trackball's wiring.
fn validate(
    hardware: &HardwareConfig,
    more: &[MatrixConfig],
    lighting: &LightingConfig,
    board: impl Iterator<Item = Pin> + Clone,
    sensor: Option<SensorWiring>,
    pins: &impl Pins,
) -> Result<(), Error> {
    let sensor = sensor.into_iter().flat_map(|wiring| wiring.pins());
    if hardware.split.offset() + hardware.local_positions(more) > MAX_KEYS {
        return Err(Error::TooManyKeys);
    }
    if hardware.split.link().is_some_and(|link| !pins.supports_link(&link)) {
        return Err(Error::Unsupported);
    }
    if lighting.pin.is_some_and(|pin| is_usable(pins, pin) && !pins.supports_lights(pin)) {
        return Err(Error::Unsupported);
    }
    let mut seen = 0u64;
    for pin in board {
        if !is_usable(pins, pin) {
            return Err(Error::UnusablePin(pin));
        }
        if seen & (1 << pin) != 0 || hardware.used_pins(more).chain(lighting.pin).chain(sensor.clone()).any(|used| used == pin) {
            return Err(Error::DuplicatePin(pin));
        }
        seen |= 1 << pin;
    }
    check_pins(hardware.used_pins(more).chain(lighting.pin).chain(sensor), &hardware.reserved_pins, pins)
}

/// The pins of the board's own parts, for [`validate`].
fn board_pins(indicators: &Indicators, power: &PowerConfig, light_power: Option<Pin>) -> impl Iterator<Item = Pin> + Clone {
    indicators.pin.into_iter().chain(power.battery.pins()).chain(light_power)
}

/// Every pin must exist, be free for wiring, not be reserved and appear once.
fn check_pins(wanted: impl Iterator<Item = Pin>, reserved: &[Pin], pins: &impl Pins) -> Result<(), Error> {
    let mut seen = 0u64;
    for pin in wanted {
        if !is_usable(pins, pin) {
            return Err(Error::UnusablePin(pin));
        }
        if reserved.contains(&pin) {
            return Err(Error::ReservedPin(pin));
        }
        if seen & (1 << pin) != 0 {
            return Err(Error::DuplicatePin(pin));
        }
        seen |= 1 << pin;
    }
    Ok(())
}
