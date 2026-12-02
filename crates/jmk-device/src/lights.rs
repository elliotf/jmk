//! Works out what colour every light shows.

use jmk_core::Millis;
use jmk_proto::{
    ColorOrder,
    Effect,
    Indicator,
    Indicators,
    KeyGeometry,
    KeyParts,
    Led,
    LightZone,
    LightingConfig,
    LightingPattern,
    LightingPatternZone,
    Pin,
    Shows,
    LAYER_HUES,
    MAX_LEDS,
};

use crate::pins::{
    Pins,
    Pull,
};

/// Time between frames.
const FRAME_MS: Millis = 20;
/// An unchanged picture is sent again this often, for a chain that got its
/// power after the controller did.
const REPEAT_MS: Millis = 1000;
/// How much a pressed key's glow fades per frame, out of 255.
const FADE: u8 = 10;
/// Brightness of the one light shown by [`Lights::identify`].
const IDENTIFY: u8 = 90;
/// Ripples running at once; a further key press replaces the oldest.
const RIPPLES: usize = 6;
/// Width of a ripple's ring, in the lights' coordinates (0..=255 across).
const RING: u32 = 40;
/// How long the chain's power stays on after the lights went dark, so that
/// typing does not switch it on and off all the time.
const POWER_LINGER_MS: Millis = 3000;
/// How long a chain needs after its power came on before it takes colours.
const POWER_SETTLE_MS: Millis = 120;

/// A [`LightingPattern`] and when it started, on the clock both halves of
/// a split go by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlayingPattern {
    pub pattern: LightingPattern,
    pub started: Millis,
}

/// What one zone of lights shows under a pattern: a fade from `from` to
/// `to`, begun at `began` (in the time of one round of the steps). Without
/// `from`, from what the lights showed without the pattern.
#[derive(Clone, Copy)]
struct Fade {
    from: Option<[u8; 3]>,
    to: [u8; 3],
    began: Millis,
}

impl Fade {
    /// How far along the fade is at `at`, out of 255.
    fn progress(&self, at: Millis, fade_ms: u16) -> u8 {
        match fade_ms {
            0 => 255,
            ms => ((at.saturating_sub(self.began)) * 255 / ms as Millis).min(255) as u8,
        }
    }

    /// The colour at `at`, over the lights' own `under`.
    fn color(&self, at: Millis, fade_ms: u16, under: [u8; 3]) -> [u8; 3] {
        blend(self.from.unwrap_or(under), self.to, self.progress(at, fade_ms))
    }
}

/// The keys' and the underglow's fades, in that order.
type Zones = [Option<Fade>; 2];

impl PlayingPattern {
    /// How long one round of the steps takes.
    fn round(&self) -> Millis {
        self.pattern.steps.iter().map(|step| step.ms as Millis).sum()
    }

    /// The zones at `clock`, or nothing once the pattern is over.
    fn zones(&self, clock: Millis) -> Option<(Zones, Millis)> {
        let round = self.round().max(1);
        let elapsed = clock.saturating_sub(self.started);
        let rounds = elapsed / round;
        if self.pattern.repeats != 0 && rounds >= self.pattern.repeats as Millis {
            return None;
        }
        // A later round fades on from where the one before ended. A fade
        // still on its way from the lights' own picture counts as done.
        let start = if rounds == 0 || clock < self.started {
            [None; 2]
        } else {
            self.walk([None; 2], round).map(|fade| {
                fade.map(|fade| {
                    let to = self.settled(&fade, round);
                    Fade { from: Some(to), to, began: 0 }
                })
            })
        };
        let at = if clock < self.started { 0 } else { elapsed % round };
        Some((if clock < self.started { start } else { self.walk(start, at) }, at))
    }

    /// The zones `at` into a round that started with `zones`.
    fn walk(&self, mut zones: Zones, at: Millis) -> Zones {
        let mut began = 0;
        for step in &self.pattern.steps {
            if began > at {
                break;
            }
            let indexes: &[usize] = match step.zone {
                LightingPatternZone::All => &[0, 1],
                LightingPatternZone::Keys => &[0],
                LightingPatternZone::Underglow => &[1],
            };
            for &index in indexes {
                let from = zones[index].map(|fade| self.settled(&fade, began));
                zones[index] = Some(Fade { from, to: step.color, began });
            }
            began += step.ms as Millis;
        }
        zones
    }

    /// The colour a fade has reached at `at`, where one fixed colour is
    /// needed to fade on from. One that started from the lights' own
    /// picture is taken as having arrived.
    fn settled(&self, fade: &Fade, at: Millis) -> [u8; 3] {
        match fade.from {
            Some(from) => blend(from, fade.to, fade.progress(at, self.pattern.fade_ms)),
            None => fade.to,
        }
    }
}

#[derive(Clone, Copy)]
struct Ripple {
    x: u8,
    y: u8,
    started: Millis,
}

/// What the indicator lights show and how: the indicators, how bright each
/// one is by its place in the list, and the layers' colours for
/// [`Shows::TopLayer`].
#[derive(Clone, Copy)]
pub(crate) struct IndicatorLooks<'a> {
    pub indicators: &'a Indicators,
    pub levels: &'a [u8],
    pub layer_colors: &'a [u8],
}

pub(crate) struct Lights {
    frame: [[u8; 3]; MAX_LEDS],
    /// Glow left on each light from a key press.
    heat: [u8; MAX_LEDS],
    ripples: [Option<Ripple>; RIPPLES],
    next_frame: Millis,
    last_sent: Option<Millis>,
    identify: Option<u8>,
    pattern: Option<PlayingPattern>,
    /// Whether the plain light is on, once it was set.
    plain: Option<bool>,
    /// The chain's power: when it came on, and when the lights last showed
    /// something.
    powered: Option<Millis>,
    lit_at: Option<Millis>,
    /// How many lights the last picture sent had. A chain keeps the colours
    /// it was last given, so lights left off a shorter picture are sent
    /// dark once.
    sent_len: usize,
}

impl Lights {
    pub const fn new() -> Self {
        Self {
            frame: [[0; 3]; MAX_LEDS],
            heat: [0; MAX_LEDS],
            ripples: [None; RIPPLES],
            next_frame: 0,
            last_sent: None,
            identify: None,
            pattern: None,
            plain: None,
            powered: None,
            lit_at: None,
            sent_len: 0,
        }
    }

    /// Show only this light, or go back to the effects.
    pub fn identify(&mut self, led: Option<u8>) {
        self.identify = led;
        self.changed();
    }

    /// Show this over the lights from now on, or nothing over them.
    pub fn set_pattern(&mut self, pattern: Option<PlayingPattern>) {
        self.pattern = pattern;
    }

    /// Send the next picture even if it looks the same.
    pub fn changed(&mut self) {
        self.last_sent = None;
        self.plain = None;
    }

    /// A key of either half went down. `layout` is where every key sits,
    /// the same on both halves, so a ripple starts in the same place on
    /// each.
    pub fn key_pressed(
        &mut self,
        config: &LightingConfig,
        layout: &[KeyGeometry],
        parts: &KeyParts,
        pos: u16,
        now: Millis,
    ) {
        for (heat, led) in self.heat.iter_mut().zip(&config.leds) {
            if led.key == Led::UNDERGLOW || led.key as u16 == pos {
                *heat = 255;
            }
        }
        if Effect::Ripple != config.keys.effect && Effect::Ripple != config.underglow.effect {
            return;
        }
        let Some((x, y)) = key_place(layout, parts, pos as usize) else { return };
        let slot = match self.ripples.iter().position(Option::is_none) {
            Some(free) => free,
            None => (0..RIPPLES).min_by_key(|&i| self.ripples[i].map_or(0, |r| r.started)).unwrap_or(0),
        };
        self.ripples[slot] = Some(Ripple { x, y, started: now });
    }

    /// `clock` is the time the effects move by: the same on both halves of
    /// a split, so they move as one. `state` is the active layers and the
    /// lock keys as the computer reports them, for the indicators.
    /// `power` is the pin that switches the chain's power, if it has one.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        config: &LightingConfig,
        looks: IndicatorLooks,
        power: Option<Pin>,
        state: (u8, u8),
        now: Millis,
        clock: Millis,
        pins: &mut impl Pins,
    ) {
        let indicators = looks.indicators;
        if now < self.next_frame {
            return;
        }
        self.next_frame = now + FRAME_MS;
        for ripple in &mut self.ripples {
            if ripple.is_some_and(|r| ripple_radius(config, now - r.started) > 362 + RING) {
                *ripple = None;
            }
        }
        // The last indicator of a light whose state is on, with its colour.
        let shown = |led: usize| {
            let at = indicators
                .list
                .iter()
                .rposition(|i| i.led as usize == led && is_on(i.shows, state, looks.layer_colors))?;
            let i = indicators.list[at];
            let (hue, sat) = match i.shows {
                Shows::TopLayer => top_layer_color(state.0, looks.layer_colors)?,
                _ => (i.hue, i.sat),
            };
            Some(hsv(hue, sat, looks.levels.get(at).copied().unwrap_or(255)))
        };
        if let Some(pin) = indicators.pin {
            let plain = shown(Indicator::BOARD as usize).is_some();
            if self.plain != Some(plain) {
                self.plain = Some(plain);
                if plain != indicators.active_low {
                    pins.drive_high(pin);
                } else {
                    pins.drive_low(pin);
                }
            }
        }
        if config.leds.is_empty() {
            if self.sent_len > 0 {
                self.darken(pins);
            }
            self.power_off(power, pins);
            return;
        }
        let over = self.pattern.as_ref().map(|pattern| (pattern.zones(clock), pattern.pattern.fade_ms));
        if let Some((None, _)) = over {
            self.pattern = None;
        }
        let count = config.leds.len();
        let mut different = false;
        for (index, led) in config.leds.iter().enumerate() {
            let zone = if led.key == Led::UNDERGLOW { &config.underglow } else { &config.keys };
            let rgb = match self.identify {
                Some(shown) if shown as usize == index => [IDENTIFY; 3],
                Some(_) => [0; 3],
                None => {
                    // An indicator showing its state, such as the layer, is
                    // above a pattern; the pattern is above the effects.
                    let effect = || match zone.effect {
                        Effect::Ripple => ripple_color(zone, led, &self.ripples, config, now),
                        _ => color(zone, led, self.heat[index], clock),
                    };
                    let place = (led.key == Led::UNDERGLOW) as usize;
                    let rgb = match (shown(index), over) {
                        (Some(rgb), _) => rgb,
                        (None, Some((Some((zones, at)), fade_ms))) => {
                            let own = effect();
                            zones[place].map_or(own, |fade| fade.color(at, fade_ms, own))
                        }
                        (None, _) => effect(),
                    };
                    scale(rgb, config.limit)
                }
            };
            let wire = match config.order {
                ColorOrder::Grb => [rgb[1], rgb[0], rgb[2]],
                ColorOrder::Rgb => rgb,
            };
            different |= self.frame[index] != wire;
            self.frame[index] = wire;
            self.heat[index] = self.heat[index].saturating_sub(FADE);
        }
        if let Some(pin) = power {
            if self.frame[..count].iter().any(|rgb| *rgb != [0; 3]) {
                self.lit_at = Some(now);
            }
            let wanted = self.lit_at.is_some_and(|at| now < at + POWER_LINGER_MS);
            match (self.powered, wanted) {
                (None, true) => {
                    pins.drive_high(pin);
                    self.powered = Some(now);
                }
                (Some(_), false) => {
                    pins.input(pin, Pull::None);
                    self.powered = None;
                }
                _ => {}
            }
            // The chain takes colours once its power has settled: send the
            // picture again then.
            if self.powered.is_some_and(|on| now >= on + POWER_SETTLE_MS && now < on + POWER_SETTLE_MS + FRAME_MS) {
                different = true;
            }
        }
        different |= self.sent_len > count;
        if different || self.last_sent.is_none_or(|at| now >= at + REPEAT_MS) {
            self.last_sent = Some(now);
            let len = count.max(self.sent_len);
            self.frame[count..len].fill([0; 3]);
            pins.show_lights(&self.frame[..len]);
            self.sent_len = count;
        }
    }

    /// Send every light that was lit dark, e.g. on a data pin that is about
    /// to be given up: the chain would keep its colours otherwise. Returns
    /// whether there was anything to darken.
    pub fn darken(&mut self, pins: &mut impl Pins) -> bool {
        let len = core::mem::take(&mut self.sent_len);
        if len == 0 {
            return false;
        }
        self.frame[..len].fill([0; 3]);
        pins.show_lights(&self.frame[..len]);
        // Whatever comes next is sent in full.
        self.changed();
        true
    }

    /// Switch the chain's power off now, before the board sleeps.
    pub fn power_off(&mut self, power: Option<Pin>, pins: &mut impl Pins) {
        if let (Some(pin), Some(_)) = (power, self.powered.take()) {
            pins.input(pin, Pull::None);
        }
    }
}

fn is_on(shows: Shows, (layers, locks): (u8, u8), layer_colors: &[u8]) -> bool {
    // The lock keys as in the keyboard's output report.
    match shows {
        Shows::NumLock => locks & 1 != 0,
        Shows::CapsLock => locks & 2 != 0,
        Shows::ScrollLock => locks & 4 != 0,
        Shows::Layer(layer) => layer < 8 && layers >> layer & 1 != 0,
        Shows::TopLayer => top_layer_color(layers, layer_colors).is_some(),
    }
}

/// The colour of the highest layer that is on, the way the app shows layer
/// colours: a layer's own, or one by its place; the base has none unless it
/// was given one.
fn top_layer_color(layers: u8, layer_colors: &[u8]) -> Option<(u8, u8)> {
    let top = 7usize.saturating_sub(layers.leading_zeros() as usize);
    let chosen = layer_colors.get(top).copied().unwrap_or(0) as usize;
    let number = match chosen {
        1..=10 => chosen,
        _ if top == 0 => return None,
        _ => (top - 1) % LAYER_HUES.len() + 1,
    };
    Some(LAYER_HUES[number - 1])
}

fn color(zone: &LightZone, led: &Led, heat: u8, now: Millis) -> [u8; 3] {
    // A full cycle takes about 26 s at speed 1 and 0.4 s at speed 255.
    let phase = (now * (zone.speed as Millis + 1) / 100) as u8;
    match zone.effect {
        Effect::Off => [0; 3],
        Effect::Solid => hsv(zone.hue, zone.sat, zone.val),
        Effect::Breathing => {
            // Up and down in a triangle, squared so the dark end lasts.
            let wave = if phase < 128 { phase * 2 } else { (255 - phase) * 2 } as u16;
            let level = 8 + wave * wave / 264;
            hsv(zone.hue, zone.sat, (zone.val as u16 * level.min(255) / 255) as u8)
        }
        Effect::Rainbow => hsv(zone.hue.wrapping_add(led.x).wrapping_sub(phase), zone.sat.max(1), zone.val),
        Effect::Reactive => hsv(zone.hue, zone.sat, (zone.val as u16 * heat as u16 / 255) as u8),
        // Drawn by `ripple_color`.
        Effect::Ripple => [0; 3],
    }
}

/// How far a ripple has run after `age` ms, in the lights' coordinates.
fn ripple_radius(config: &LightingConfig, age: Millis) -> u32 {
    // From about 100 units a second at speed 0 to 610 at 255.
    let speed = config.keys.speed.max(config.underglow.speed) as Millis;
    (age * (100 + speed * 2) / 1000) as u32
}

fn ripple_color(
    zone: &LightZone,
    led: &Led,
    ripples: &[Option<Ripple>],
    config: &LightingConfig,
    now: Millis,
) -> [u8; 3] {
    let mut level = 0u32;
    for ripple in ripples.iter().flatten() {
        let age = now.saturating_sub(ripple.started);
        let radius = ripple_radius(config, age);
        let dx = led.x as i32 - ripple.x as i32;
        let dy = led.y as i32 - ripple.y as i32;
        let distance = isqrt((dx * dx + dy * dy) as u32);
        let off = distance.abs_diff(radius);
        if off >= RING {
            continue;
        }
        // Brightest on the ring's middle, dimmer the further it has run.
        let across = 255 * (RING - off) / RING;
        let fade = 255u32.saturating_sub(radius * 255 / (362 + RING));
        level = level.max(across * fade / 255);
    }
    hsv(zone.hue, zone.sat, (zone.val as u32 * level / 255) as u8)
}

fn isqrt(n: u32) -> u32 {
    let mut root = 0u32;
    let mut bit = 1u32 << 30;
    let mut n = n;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        if n >= root + bit {
            n -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    root
}

/// Where the middle of a key sits in the lights' coordinates, as the
/// configurator places a light under it (`placeAtKey` in
/// app/src/lib/lighting.ts): 0..=255 across the longer side of the box
/// around all keys, turned as they are drawn.
pub(crate) fn key_place(layout: &[KeyGeometry], parts: &KeyParts, pos: usize) -> Option<(u8, u8)> {
    let key = layout.get(pos).filter(|key| key.w > 0)?;
    let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for (index, key) in layout.iter().enumerate().filter(|(_, key)| key.w > 0) {
        let second = parts.iter().find(|part| part.key as usize == index && part.w > 0 && part.h > 0);
        let rects = [
            Some((key.x as i32, key.y as i32, key.w as i32, key.h as i32)),
            second.map(|p| (key.x as i32 + p.x as i32, key.y as i32 + p.y as i32, p.w as i32, p.h as i32)),
        ];
        for (x, y, w, h) in rects.into_iter().flatten() {
            for (cx, cy) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
                let (cx, cy) = turn(key, cx, cy);
                left = left.min(cx);
                top = top.min(cy);
                right = right.max(cx);
                bottom = bottom.max(cy);
            }
        }
    }
    let size = (right - left).max(bottom - top).max(1);
    let scale = |value: i32| ((value * 255 * 2 + size) / (size * 2)).clamp(0, 255) as u8;
    Some((scale(key.x as i32 + key.w as i32 / 2 - left), scale(key.y as i32 + key.h as i32 / 2 - top)))
}

/// A point of the layout turned around the key's centre by its angle.
fn turn(key: &KeyGeometry, x: i32, y: i32) -> (i32, i32) {
    let degrees = ((key.r as i32 + 5).div_euclid(10)).rem_euclid(360);
    let (sin, cos) = (sine(degrees), sine(degrees + 90));
    let cx = key.x as i32 + key.w as i32 / 2;
    let cy = key.y as i32 + key.h as i32 / 2;
    let (dx, dy) = (x - cx, y - cy);
    (cx + (dx * cos - dy * sin) / 16384, cy + (dx * sin + dy * cos) / 16384)
}

/// The sine of whole degrees, times 16384.
fn sine(degrees: i32) -> i32 {
    // Every 6 degrees from 0 to 90; between them straight lines, which are
    // off by less than 0.1 %.
    const TABLE: [i32; 16] =
        [0, 1713, 3406, 5063, 6664, 8192, 9630, 10963, 12176, 13255, 14189, 14968, 15582, 16026, 16294, 16384];
    let degrees = degrees.rem_euclid(360);
    let (quarter, sign) = match degrees {
        0..=90 => (degrees, 1),
        91..=180 => (180 - degrees, 1),
        181..=270 => (degrees - 180, -1),
        _ => (360 - degrees, -1),
    };
    let (step, rest) = (quarter / 6, quarter % 6);
    let low = TABLE[step as usize];
    let high = TABLE[(step as usize + 1).min(15)];
    sign * (low + (high - low) * rest / 6)
}

/// `progress` out of 255 of the way from `from` to `to`.
fn blend(from: [u8; 3], to: [u8; 3], progress: u8) -> [u8; 3] {
    let part = |a: u8, b: u8| (a as i32 + (b as i32 - a as i32) * progress as i32 / 255) as u8;
    [part(from[0], to[0]), part(from[1], to[1]), part(from[2], to[2])]
}

fn scale(rgb: [u8; 3], limit: u8) -> [u8; 3] {
    rgb.map(|part| (part as u16 * limit as u16 / 255) as u8)
}

/// Hue, saturation and brightness (each 0..=255) as red, green and blue.
pub(crate) fn hsv(hue: u8, sat: u8, val: u8) -> [u8; 3] {
    if sat == 0 {
        return [val; 3];
    }
    // Six regions of 43 hue steps each.
    let region = hue / 43;
    let rest = (hue - region * 43) as u16 * 6;
    let (sat, val) = (sat as u16, val as u16);
    let p = (val * (255 - sat) / 255) as u8;
    let q = (val * (255 - sat * rest / 255) / 255) as u8;
    let t = (val * (255 - sat * (255 - rest) / 255) / 255) as u8;
    let val = val as u8;
    match region {
        0 => [val, t, p],
        1 => [q, val, p],
        2 => [p, val, t],
        3 => [p, q, val],
        4 => [t, p, val],
        _ => [val, p, q],
    }
}
