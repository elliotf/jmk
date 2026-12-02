//! Data model and wire protocol shared by the firmware and the configurator.
//!
//! Messages are serialised with postcard and split into fixed-size HID
//! reports by [`frame`].
#![cfg_attr(not(test), no_std)]
// A panic stops the keys until the watchdog restarts the chip, so code that
// runs on a keyboard has no unwrap or expect; tests may.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod frame;

pub use heapless::{
    String,
    Vec,
};
use jmk_core::{
    Action,
    Combo,
    ComboOptions,
    HoldTapProfile,
    MacroStep,
};
use serde::{
    Deserialize,
    Serialize,
};

/// 2 added the layer events and [`Request::HoldLow`]; 3 added lighting; 4 layer colours;
/// 11 combo options, more groups of switches and [`Request::SetDoubles`]; from 12 the
/// halves of a split share what their lights show; 13 lights that show a state;
/// 14 layers that are on while others are; 15 [`Request::SetScan`]; 16 [`Request::Peer`];
/// 17 mouse keys; 18 [`Request::SetPointing`]; 19 [`Request::HostScroll`]; 20 keys made
/// of two rectangles, [`Request::SetKeyParts`]; 21 [`Request::WatchLog`]; 22 [`LinkConfig::Ble`]
/// with a main half; 23 [`jmk_core::Basic::Wireless`], [`Request::SetPower`] and
/// [`Request::GetBattery`]; 24 [`Effect::Ripple`] and [`Request::SetLightPower`];
/// 25 [`Shows::TopLayer`], [`Request::SetIndicatorLevels`] and 16 indicators;
/// 26 [`Request::FindSensors`]; 27 a list of pointers,
/// [`Request::SetPointers`], which retired [`Request::GetPointing`] and
/// [`Request::SetPointing`]; 28 lighting patterns,
/// [`Request::LoadLightingPattern`].
pub const PROTOCOL_VERSION: u16 = 28;

/// Hosts a keyboard with a radio stays paired with, one per profile; see
/// [`jmk_core::Wireless`].
pub const BLUETOOTH_PROFILES: u8 = 4;

/// What runs on the keyboard, as the app compares it with the firmware it
/// carries to offer an update. Count it up with every change to the firmware
/// that a keyboard should get, also one that leaves the protocol alone.
pub const FIRMWARE_VERSION: (u8, u8, u8) = (0, 13, 0);

pub const MAX_KEYS: usize = 128;
pub const MAX_LAYERS: usize = 8;
pub const MAX_COMBOS: usize = 16;
pub const MAX_HOLD_TAP_PROFILES: usize = 4;
pub const MAX_MATRIX_ROWS: usize = 16;
pub const MAX_MATRIX_COLS: usize = 24;
/// Bytes of text in one [`Event::Log`]; longer messages are cut short.
pub const MAX_LOG_TEXT: usize = 120;
pub const MAX_DIRECT_PINS: usize = 64;
/// Groups of switches a board can have besides its first one.
pub const MAX_MORE_WIRING: usize = 7;
/// Positions a board can have that read a switch a second time.
pub const MAX_DOUBLES: usize = 16;
pub const MAX_RESERVED_PINS: usize = 32;
pub const MAX_PROBE_PINS: usize = 48;
pub const MAX_CONTACTS: usize = 16;
pub const MAX_ENCODERS: usize = 4;
pub const MAX_MACROS: usize = 16;
/// Steps shared by all macros.
pub const MAX_MACRO_STEPS: usize = 512;
pub const MACRO_STEPS_PER_CHUNK: usize = 32;
/// Bytes of UTF-8 in the name of a macro.
pub const MAX_MACRO_NAME: usize = 16;
/// Keys in one row of letters.
pub const LETTER_ROW_KEYS: usize = 10;
/// The key positions of the top, home and bottom row of letters, left to
/// right. Empty rows when the user never said where the letters are.
pub type LetterRows = [Vec<u8, LETTER_ROW_KEYS>; 3];
pub const LAYOUT_KEYS_PER_CHUNK: usize = 16;
/// Keys that can have a second rectangle, like an ISO Enter. A keyboard has
/// a handful at most; all of them fit in one message.
pub const MAX_KEY_PARTS: usize = 16;
pub const MAX_NAME: usize = 32;
/// Lights on one chain.
pub const MAX_LEDS: usize = 120;
/// Lights that show a state.
pub const MAX_INDICATORS: usize = 16;
/// Actions per keymap read/write message.
pub const ACTIONS_PER_CHUNK: usize = 16;
/// Largest serialised message in either direction.
pub const MAX_MESSAGE: usize = 512;
/// Largest message for the other half of a split that fits into
/// [`Request::Peer`], and from it into [`Event::Peer`].
pub const MAX_PEER_MESSAGE: usize = MAX_MESSAGE - 8;

/// A GPIO number in the microcontroller's own numbering
/// (RP2040: GPIO n; nRF52840: P0.n = n, P1.n = 32 + n).
pub type Pin = u8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiodeDirection {
    /// Rows are driven low one at a time, columns are read.
    Col2Row,
    /// Columns are driven low one at a time, rows are read.
    Row2Col,
    /// Two switches per crossing, their diodes pointing opposite ways (a
    /// "duplex" matrix). Scanned once in each direction.
    Both,
}

/// How the switches are wired. Key positions are numbered in the order given
/// in each variant's documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatrixConfig {
    #[default]
    None,
    /// One pin per switch. Position = index into `pins`.
    Direct {
        pins: Vec<Pin, MAX_DIRECT_PINS>,
        /// Switches connect the pin to supply instead of ground.
        active_high: bool,
    },
    /// Row/column matrix. Position = row * cols.len() + col. With diodes
    /// both ways the switches found by driving the rows come first, then
    /// as many again for those found by driving the columns.
    Matrix { rows: Vec<Pin, MAX_MATRIX_ROWS>, cols: Vec<Pin, MAX_MATRIX_COLS>, diodes: DiodeDirection },
}

impl MatrixConfig {
    pub fn key_count(&self) -> usize {
        match self {
            MatrixConfig::None => 0,
            MatrixConfig::Direct { pins, .. } => pins.len(),
            MatrixConfig::Matrix { rows, cols, diodes } => {
                rows.len() * cols.len() * if *diodes == DiodeDirection::Both { 2 } else { 1 }
            }
        }
    }

    pub fn pins(&self) -> impl Iterator<Item = Pin> + '_ {
        let (a, b): (&[Pin], &[Pin]) = match self {
            MatrixConfig::None => (&[], &[]),
            MatrixConfig::Direct { pins, .. } => (pins, &[]),
            MatrixConfig::Matrix { rows, cols, .. } => (rows, cols),
        };
        a.iter().chain(b).copied()
    }
}

/// A rotary encoder. Each one adds two positions after the switches:
/// counter-clockwise, then clockwise. A detent acts as a tap on that position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderConfig {
    pub a: Pin,
    pub b: Pin,
    /// Signal changes per click, usually 4 (sometimes 2).
    pub steps_per_detent: u8,
}

/// How two halves talk to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkConfig {
    /// Serial cable, each side's `tx` wired to the other's `rx`.
    Uart { tx: Pin, rx: Pin },
    /// Bluetooth between the halves (chips with a radio only). The main half
    /// is the one computers connect to over Bluetooth, and it connects to
    /// the other half; exactly one of the two has `main` set. Which half
    /// holds the first positions has nothing to do with it.
    ///
    /// Up to protocol 21 this kind carried nothing. No firmware accepted it
    /// then and no configurator sent it, so nothing stored or sent before
    /// can hold the old form.
    Ble { main: bool },
    /// Serial over a single wire that joins the same kind of pin on both
    /// halves. The halves take turns: nobody holds the wire high, so two
    /// talking at once cannot harm each other.
    Wire { pin: Pin },
}

/// Whether this board is one half of a split keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitConfig {
    /// A keyboard in one piece.
    #[default]
    None,
    /// One half. Both halves hold the whole keymap, and the one a computer
    /// is listening to does the typing for both. `offset` is where this
    /// half's positions start in the keymap: 0 for the first half, the
    /// first half's number of positions for the second.
    Half { link: LinkConfig, offset: u16 },
}

impl SplitConfig {
    pub fn link(&self) -> Option<LinkConfig> {
        match self {
            SplitConfig::None => None,
            SplitConfig::Half { link, .. } => Some(*link),
        }
    }

    /// Where this board's positions start in the keymap.
    pub fn offset(&self) -> usize {
        match self {
            SplitConfig::None => 0,
            SplitConfig::Half { offset, .. } => *offset as usize,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareConfig {
    pub matrix: MatrixConfig,
    /// Pins wired to displays, LEDs, power circuits and the like. Scanning
    /// and wiring detection never touch them.
    pub reserved_pins: Vec<Pin, MAX_RESERVED_PINS>,
    pub debounce_ms: u8,
    pub encoders: Vec<EncoderConfig, MAX_ENCODERS>,
    pub split: SplitConfig,
}

/// Further groups of switches on the same board, for one that mixes wiring
/// styles: a matrix with a few keys on pins of their own, say. Their
/// positions follow those of [`HardwareConfig::matrix`], group after group.
/// Kept apart from [`HardwareConfig`] so that older firmware and saves still
/// read.
pub type MoreWiring = Vec<MatrixConfig, MAX_MORE_WIRING>;

/// Positions the board never reports, counted like its own switches (before
/// [`SplitConfig::Half::offset`]). A switch without a diode in a matrix read
/// in both directions closes both positions of its crossing; the second of
/// them is listed here, so the switch is one key.
pub type Doubles = Vec<u16, MAX_DOUBLES>;
/// How this board's own switches are read, beyond which pins they use. Kept
/// apart from [`HardwareConfig`] like [`MoreWiring`], so that older firmware
/// and saves still read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanConfig {
    /// Positions of this board's own switches (counted from 0 on each half)
    /// that read closed at rest and open while pressed: light-beam and other
    /// sensor keys whose output works the other way round, like the centre
    /// key of a Svalboard finger cluster. Ascending, each at most once.
    pub inverted: Vec<u8, MAX_KEYS>,
    /// Microseconds to wait after pulling a matrix line low before reading
    /// it, which is also the time the line before has to go quiet; 0 for the
    /// usual few. Keys whose sensors get their power through the line need
    /// longer. Every line waits this long on every scan, once a millisecond.
    pub settle_us: u16,
    /// Hold the matrix lines that are not being read high, instead of
    /// leaving them to the weak pull-ups. For lines that switch power to
    /// sensors through a transistor (the Svalboard's rows): a pull-up is too
    /// weak to switch them off, and every cluster then shows every key. The
    /// firmware drives a pin high only for this, and only on the lines it
    /// pulls low to read, so nothing else may drive them. Not for a matrix
    /// read in both directions.
    pub drive_idle_high: bool,
}

impl ScanConfig {
    /// The longest wait between lines the firmware accepts.
    pub const MAX_SETTLE_US: u16 = 200;
}

/// A PixArt PMW3360 or PMW3389 motion sensor, as in most trackballs, on four
/// pins of its own. The firmware tells the two apart by what they report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensorWiring {
    /// Clock, data to the sensor, data from it, and chip select.
    pub sck: Pin,
    pub mosi: Pin,
    pub miso: Pin,
    pub cs: Pin,
}

impl SensorWiring {
    pub fn pins(&self) -> [Pin; 4] {
        [self.sck, self.mosi, self.miso, self.cs]
    }
}

/// The sensors the firmware knows, as found on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SensorModel {
    Pmw3360,
    Pmw3389,
}

impl SensorModel {
    /// The sensitivity it can be set to, in counts per inch, and the step.
    pub const fn cpi_range(self) -> (u16, u16, u16) {
        match self {
            SensorModel::Pmw3360 => (100, 12_000, 100),
            SensorModel::Pmw3389 => (50, 16_000, 50),
        }
    }
}

/// A device that answered on I2C, and the pins it answered on; see
/// [`Request::FindSensors`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundSensor {
    /// Its 7-bit address, which says what it is (0x2A a Cirque Pinnacle,
    /// 0x74 an Azoteq IQS5xx).
    pub address: u8,
    pub sda: Pin,
    pub scl: Pin,
}

/// Devices a [`Response::Sensors`] lists at most.
pub const MAX_FOUND_SENSORS: usize = 16;

/// The one trackball of a board, as firmware before the list of pointers
/// kept it. Still read from old saves (each becomes a [`Pointer`]) and
/// still in the retired [`Request::SetPointing`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointingConfig {
    /// `None` for a board without one.
    pub sensor: Option<SensorWiring>,
    /// Counts per inch the sensor reports; rounded to what it can do.
    pub cpi: u16,
    /// How the sensor sits: its axes are swapped first, then turned round.
    /// Right and down are positive afterwards.
    pub swap_xy: bool,
    pub invert_x: bool,
    pub invert_y: bool,
    /// The ball turns the wheel instead of moving the pointer. A key can
    /// swap the roles of the two balls of a split; see
    /// [`jmk_core::PointingKey::SwapRoles`].
    pub scroll: bool,
    /// Sensor counts per step of the wheel while scrolling.
    pub scroll_counts: u8,
}

impl PointingConfig {
    pub const DEFAULT_CPI: u16 = 800;
    pub const DEFAULT_SCROLL_COUNTS: u8 = 40;
    pub const NONE: PointingConfig = PointingConfig {
        sensor: None,
        cpi: Self::DEFAULT_CPI,
        swap_xy: false,
        invert_x: false,
        invert_y: false,
        scroll: false,
        scroll_counts: Self::DEFAULT_SCROLL_COUNTS,
    };
}

impl Default for PointingConfig {
    fn default() -> Self {
        Self::NONE
    }
}

/// [`Response::Pointing`]: the configuration and the sensor found with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointingStatus {
    pub config: PointingConfig,
    /// `None` while no sensor answers on the configured pins.
    pub found: Option<SensorModel>,
}

impl PointingConfig {
    /// The trackball as the first entry of a list of pointers, if there is one.
    pub fn pointer(&self) -> Option<Pointer> {
        let Self { sensor, cpi, swap_xy, invert_x, invert_y, scroll, scroll_counts } = self.clone();
        Some(Pointer {
            wiring: PointerWiring::Pmw33xx(sensor?),
            cpi,
            swap_xy,
            invert_x,
            invert_y,
            scroll,
            scroll_counts,
        })
    }
}

/// Pointing devices a board (each half of a split) holds at most.
pub const MAX_POINTERS: usize = 4;

/// What a pointing device is, and how it is wired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerWiring {
    /// A PixArt PMW3360 or PMW3389 trackball sensor, on four pins of its own.
    Pmw33xx(SensorWiring),
    /// A Cirque Pinnacle trackpad on I2C, at its address 0x2A. Other I2C
    /// devices may share its two pins.
    Cirque { sda: Pin, scl: Pin },
}

impl PointerWiring {
    /// The I2C bus it sits on, as (SDA, SCL), if it is an I2C device.
    pub fn i2c(&self) -> Option<(Pin, Pin)> {
        match *self {
            PointerWiring::Pmw33xx(_) => None,
            PointerWiring::Cirque { sda, scl } => Some((sda, scl)),
        }
    }

    /// Its I2C address, if it is an I2C device. Two devices on one bus need
    /// different ones.
    pub fn address(&self) -> Option<u8> {
        match *self {
            PointerWiring::Pmw33xx(_) => None,
            PointerWiring::Cirque { .. } => Some(0x2A),
        }
    }

    pub fn pins(&self) -> Vec<Pin, 4> {
        match *self {
            PointerWiring::Pmw33xx(wiring) => Vec::from_slice(&wiring.pins()).unwrap_or_default(),
            PointerWiring::Cirque { sda, scl } => Vec::from_slice(&[sda, scl]).unwrap_or_default(),
        }
    }
}

/// A pointing device of this board: a trackball, a trackpad. Each half of a
/// split has its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pointer {
    pub wiring: PointerWiring,
    /// Counts per inch a trackball's sensor reports; rounded to what it can
    /// do. A trackpad has its own fixed resolution.
    pub cpi: u16,
    /// How it sits: its axes are swapped first, then turned round. Right and
    /// down are positive afterwards.
    pub swap_xy: bool,
    pub invert_x: bool,
    pub invert_y: bool,
    /// It turns the wheel instead of moving the pointer. A key can swap the
    /// roles; see [`jmk_core::PointingKey::SwapRoles`].
    pub scroll: bool,
    /// Counts per step of the wheel while scrolling.
    pub scroll_counts: u8,
}

impl Pointer {
    /// A pointer with the usual settings.
    pub const fn new(wiring: PointerWiring) -> Self {
        Pointer {
            wiring,
            cpi: PointingConfig::DEFAULT_CPI,
            swap_xy: false,
            invert_x: false,
            invert_y: false,
            scroll: false,
            scroll_counts: PointingConfig::DEFAULT_SCROLL_COUNTS,
        }
    }
}

/// A pointing device as [`Response::Pointers`] lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerStatus {
    pub pointer: Pointer,
    /// It answers on its pins.
    pub found: bool,
}

impl HardwareConfig {
    /// Every group of switches on the board, in the order of their positions.
    pub fn wiring<'a>(&'a self, more: &'a [MatrixConfig]) -> impl Iterator<Item = &'a MatrixConfig> + Clone {
        core::iter::once(&self.matrix).chain(more)
    }

    /// Switches on the board, over all groups.
    pub fn switch_count(&self, more: &[MatrixConfig]) -> usize {
        self.wiring(more).map(MatrixConfig::key_count).sum()
    }

    /// Positions this board produces itself: switches, then two per encoder.
    pub fn local_positions(&self, more: &[MatrixConfig]) -> usize {
        self.switch_count(more) + 2 * self.encoders.len()
    }

    /// Every pin the configuration puts to use.
    pub fn used_pins<'a>(&'a self, more: &'a [MatrixConfig]) -> impl Iterator<Item = Pin> + 'a {
        let link = match self.split.link() {
            Some(LinkConfig::Uart { tx, rx }) => [Some(tx), Some(rx)],
            Some(LinkConfig::Wire { pin }) => [Some(pin), None],
            _ => [None, None],
        };
        self.wiring(more)
            .flat_map(MatrixConfig::pins)
            .chain(self.encoders.iter().flat_map(|e| [e.a, e.b]))
            .chain(link.into_iter().flatten())
    }
}

/// The order in which a light chain expects its three colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorOrder {
    /// WS2812 and SK6812, the usual keyboard lights.
    #[default]
    Grb,
    Rgb,
}

/// One light on the chain, in chain order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Led {
    /// The key position this light sits under, or [`Led::UNDERGLOW`] for a
    /// light that shines out of the bottom of the case.
    pub key: u8,
    /// Where it sits, with 0..=255 spanning the longer side of the keyboard.
    pub x: u8,
    pub y: u8,
}

impl Led {
    pub const UNDERGLOW: u8 = 255;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    #[default]
    Off,
    /// One colour.
    Solid,
    /// One colour fading in and out.
    Breathing,
    /// All colours moving across the keyboard.
    Rainbow,
    /// Dark until a key is pressed: that key's light flashes and fades. The
    /// underglow flashes on every key.
    Reactive,
    /// Dark until a key is pressed: a ring of light runs out from that key
    /// over the whole keyboard, both halves of a split alike, and fades.
    Ripple,
}

/// What one group of lights shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightZone {
    pub effect: Effect,
    /// Colour as hue, saturation and brightness, each 0..=255.
    pub hue: u8,
    pub sat: u8,
    pub val: u8,
    pub speed: u8,
}

/// A chain of addressable RGB lights (WS2812 or compatible) on one pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightingConfig {
    /// The chain's data pin. The one pin the firmware drives high; a changed
    /// pin takes effect after a restart.
    pub pin: Option<Pin>,
    pub order: ColorOrder,
    /// Every colour is scaled by this over 255, so the lights cannot draw
    /// more current than the USB port gives.
    pub limit: u8,
    pub leds: Vec<Led, MAX_LEDS>,
    /// The lights under keys. What the two zones show is the same on both
    /// halves of a split; the rest is each half's own.
    pub keys: LightZone,
    pub underglow: LightZone,
}

impl LightingConfig {
    pub const NONE: Self = Self {
        pin: None,
        order: ColorOrder::Grb,
        limit: 80,
        leds: Vec::new(),
        keys: LightZone { effect: Effect::Off, hue: 0, sat: 0, val: 0, speed: 0 },
        underglow: LightZone { effect: Effect::Off, hue: 0, sat: 0, val: 0, speed: 0 },
    };
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self::NONE
    }
}

/// Steps a [`LightingPattern`] has at most.
pub const MAX_PATTERN_STEPS: usize = 16;

/// A picture over the lights for a while, such as a notification: a list of
/// colours, each shown for a time, played once or more. It is the pattern of
/// a blink(1) notification light: `jmk pattern` takes blink(1) pattern
/// strings. Each step fades its lights from what they show to its colour
/// over `fade_ms`; a step shorter than that cuts the fade short. Lights no
/// step has reached yet show what they did, and all of them do again once
/// the pattern ends.
///
/// It is not part of the configuration: it is never saved, does not count as
/// a change, and a restart ends it. Both halves of a split show it, in step.
/// The brightness limit of [`LightingConfig::limit`] holds for it too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightingPattern {
    /// How often the steps play; 0 for over and over until it is ended.
    pub repeats: u8,
    pub fade_ms: u16,
    /// At least one, lasting more than 0 ms together.
    pub steps: Vec<LightingPatternStep, MAX_PATTERN_STEPS>,
}

/// One step of a [`LightingPattern`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightingPatternStep {
    /// Red, green, blue.
    pub color: [u8; 3],
    /// How long until the next step.
    pub ms: u16,
    pub zone: LightingPatternZone,
}

/// Which lights an [`LightingPatternStep`] colours: blink(1)'s LED 0, 1 and 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LightingPatternZone {
    All,
    Keys,
    Underglow,
}

/// A state of the keyboard that a light can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shows {
    CapsLock,
    NumLock,
    ScrollLock,
    /// This layer is on.
    Layer(u8),
    /// A layer above the base is on, or the base has a colour of its own:
    /// the light takes the highest such layer's colour from
    /// [`LAYER_HUES`], not the indicator's.
    TopLayer,
}

/// Hue and saturation of the layer colours as the keyboard stores them
/// ([`Request::SetLayerColors`]), from 1 on; 0 is none. A layer without a
/// colour of its own takes one by its place, as the app shows it: layer `n`
/// above the base has colour `(n - 1) % 10 + 1`, the base none.
pub const LAYER_HUES: [(u8, u8); 10] =
    [(27, 244), (154, 194), (113, 233), (0, 182), (192, 167), (134, 248), (234, 177), (59, 227), (17, 232), (153, 72)];

/// A light that shows a state: while the state is on it has this colour
/// instead of its zone's effect. Of several for one light the last one whose
/// state is on decides. Each one's brightness is kept apart, in
/// [`Request::SetIndicatorLevels`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Indicator {
    /// Its place on the chain, or [`Indicator::BOARD`] for the plain light,
    /// which is simply on.
    pub led: u8,
    pub shows: Shows,
    pub hue: u8,
    pub sat: u8,
}

impl Indicator {
    pub const BOARD: u8 = 255;
}

/// Lights that show a state. Each half of a split has its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Indicators {
    /// A plain light on a pin of its own, as most controller boards carry
    /// one. May be a reserved pin.
    pub pin: Option<Pin>,
    /// It lights when the pin is low.
    pub active_low: bool,
    pub list: Vec<Indicator, MAX_INDICATORS>,
}

/// How a board with a battery measures it and saves it. Kept apart from
/// [`HardwareConfig`] like [`ScanConfig`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerConfig {
    pub battery: Battery,
    /// Switch off after this many minutes without a key, on battery; a key
    /// wakes the board. 0 never does.
    pub sleep_after_min: u16,
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl PowerConfig {
    pub const DEFAULT: Self = Self { battery: Battery::None, sleep_after_min: 15 };
    /// The longest wait before sleeping that can be set: a day.
    pub const MAX_SLEEP_AFTER_MIN: u16 = 24 * 60;
}

/// Where the battery's voltage can be read. A board's own pins for this may
/// be reserved ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Battery {
    /// Not measured; Bluetooth hosts are told it is full.
    None,
    /// The cell feeds the chip's high-voltage supply pin (VDDH of an
    /// nRF52840), as on the nice!nano and the Glove80.
    Vddh,
    /// Through a voltage divider on an analog pin. `ratio_permille` is the
    /// battery's voltage over the pin's, times 1000. `enable_low` is pulled
    /// low while measuring, for a divider switched by a transistor (the
    /// XIAO nRF52840's P0.14).
    Divider { pin: Pin, ratio_permille: u16, enable_low: Option<Pin> },
}

/// A battery's state as last measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryLevel {
    /// Charge, 0 to 100.
    pub percent: u8,
    pub millivolts: u16,
    /// USB supplies power, so the battery charges if the board has a charger.
    pub usb_power: bool,
}

impl Battery {
    /// The board's pins it uses.
    pub fn pins(&self) -> impl Iterator<Item = Pin> + Clone {
        let (a, b) = match *self {
            Battery::Divider { pin, enable_low, .. } => (Some(pin), enable_low),
            Battery::None | Battery::Vddh => (None, None),
        };
        a.into_iter().chain(b)
    }
}

/// By the number of the layer: the layers, one bit each, that turn it on
/// while all of them are on. 0 for a layer without such a rule.
pub type LayersWith = [u8; MAX_LAYERS];

/// Where a key sits on the keyboard, for drawing it. Units are hundredths of
/// a standard key width; rotation is in tenths of a degree around the key's
/// centre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyGeometry {
    pub x: i16,
    pub y: i16,
    pub w: u16,
    pub h: u16,
    pub r: i16,
}

/// The second rectangle of a key made of two, like an ISO Enter, a stepped
/// Caps Lock or a big-ass Enter (`x2`, `y2`, `w2`, `h2` in
/// keyboard-layout-editor). In the units of [`KeyGeometry`]; `x` and `y`
/// count from the top-left corner of the key's first rectangle, and the key's
/// rotation turns both rectangles together around the first one's centre.
/// Kept apart from [`KeyGeometry`] like [`MoreWiring`], so that older
/// firmware and saves still read, and since few keys have one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPart {
    /// The key's index in the layout.
    pub key: u8,
    pub x: i16,
    pub y: i16,
    pub w: u16,
    pub h: u16,
}

/// The keys that have a second rectangle, by ascending [`KeyPart::key`],
/// each at most once.
pub type KeyParts = Vec<KeyPart, MAX_KEY_PARTS>;

/// Descriptive data the firmware stores but does not interpret.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub name: String<MAX_NAME>,
    /// Identifier of the controller board in the configurator's catalogue.
    pub controller: String<MAX_NAME>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mcu {
    Rp2040,
    Rp2350,
    Nrf52840,
    /// Host-side simulation.
    Simulated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub protocol: u16,
    pub firmware: (u8, u8, u8),
    pub mcu: Mcu,
    /// Bit n is set if GPIO n may be used for keyboard wiring on this chip.
    pub usable_pins: u64,
    pub max_keys: u16,
    pub max_layers: u8,
    /// Unique per chip, so the configurator can tell two halves apart.
    pub uid: [u8; 8],
}

/// How the keymaps of two connected halves compare.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitSync {
    /// The other half is away, has not said yet, or one of the two has
    /// changes that are not saved.
    #[default]
    Unknown,
    Same,
    /// The other half holds the newer keymap; this half is fetching it.
    Behind,
    /// This half holds the newer keymap; the other half is fetching it.
    Ahead,
    /// Both were changed while apart. Nothing happens until the user picks
    /// one with [`Request::ResolveSplit`].
    Conflict,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitStatus {
    /// The other half was heard from recently.
    pub connected: bool,
    /// Positions the other half last reported having.
    pub remote_positions: u16,
    /// This half is the one typing: the other half is away, has no computer
    /// listening, or both have one and this is the first half.
    pub leading: bool,
    /// Only meaningful while connected.
    pub sync: SplitSync,
    /// The other half's chip, all zeros until it has said.
    pub peer_uid: [u8; 8],
    /// How many times this half's keymap was saved with a change in it. A
    /// half that fetches the other's keymap takes its number too.
    pub revision: u32,
    /// The other half's number, 0 until it has said.
    pub peer_revision: u32,
    /// A number that is equal on two halves exactly when they hold the same
    /// keymap and key shapes.
    pub digest: u32,
    /// `digest` as it was when the halves last agreed, if they ever did.
    pub base: Option<u32>,
}

/// An electrical connection seen during wiring detection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Contact {
    /// The pin is connected to ground (a pressed direct-wired switch).
    Ground(Pin),
    /// The pin is connected to supply.
    Supply(Pin),
    /// Pulling `driven` low pulls `sensed` low. A switch without a diode
    /// shows up twice, once in each direction.
    Link { driven: Pin, sensed: Pin },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    // The wire format numbers these in order. `GetInfo` and `Reboot` must
    // keep their places for ever, so any configurator can identify and
    // update any firmware; add new requests at the end.
    GetInfo,
    Reboot {
        bootloader: bool,
    },
    GetHardware,
    /// Replace the hardware configuration. Takes effect immediately.
    SetHardware(HardwareConfig),
    GetLayerCount,
    SetLayerCount(u8),
    /// Read up to [`ACTIONS_PER_CHUNK`] actions starting at `pos`.
    GetActions {
        layer: u8,
        pos: u16,
    },
    SetActions {
        layer: u8,
        pos: u16,
        actions: Vec<Action, ACTIONS_PER_CHUNK>,
    },
    GetHoldTapProfiles,
    SetHoldTapProfile {
        index: u8,
        profile: HoldTapProfile,
    },
    GetCombos,
    SetCombos(Vec<Combo, MAX_COMBOS>),
    /// Read up to [`MACRO_STEPS_PER_CHUNK`] steps of a macro from `start`.
    GetMacro {
        index: u8,
        start: u16,
    },
    /// Replace a macro's steps from `start` to its end. Send the first chunk
    /// with `start` 0 and continue with `start` at the length so far.
    SetMacro {
        index: u8,
        start: u16,
        steps: Vec<MacroStep, MACRO_STEPS_PER_CHUNK>,
    },
    GetMeta,
    SetMeta(Meta),
    /// Read up to [`LAYOUT_KEYS_PER_CHUNK`] key shapes from `start`.
    GetLayout {
        start: u16,
    },
    /// Replace the stored key shapes from `start` to the end. The second
    /// rectangles of the keys replaced go too (see [`Request::SetKeyParts`]).
    SetLayout {
        start: u16,
        keys: Vec<KeyGeometry, LAYOUT_KEYS_PER_CHUNK>,
    },
    GetSplitStatus,
    /// Write the current configuration to flash.
    Save,
    /// Erase the stored configuration and return to defaults.
    FactoryReset,
    /// Send [`Event::Key`] for every debounced key change.
    WatchKeys(bool),
    /// Stop normal scanning and report connections between these pins.
    /// Reserved and unusable pins are rejected.
    StartProbe(Vec<Pin, MAX_PROBE_PINS>),
    StopProbe,
    /// Hold one pin low (`Some`) or let it go again (`None`). While a pin is
    /// held the keyboard does not scan its keys. Used to find a wire to
    /// another board, which sees the pin as grounded in its own wiring
    /// detection. The caller must have ruled out pins tied to supply voltage,
    /// e.g. with [`Request::StartProbe`] on this board first.
    HoldLow(Option<Pin>),
    GetLighting,
    /// Replace the lighting configuration. Colours and effects change at
    /// once; the pin after a restart.
    SetLighting(LightingConfig),
    /// Light one light of the chain on its own (`Some`), so the user can see
    /// where it sits, or return to the configured effects (`None`).
    IdentifyLed(Option<u8>),
    GetLayerColors,
    /// One colour number per layer, for whoever draws the keymap. The
    /// keyboard only stores them; 0 means none was chosen.
    SetLayerColors(Vec<u8, MAX_LAYERS>),
    GetMacroName {
        index: u8,
    },
    /// What the user calls a macro. The keyboard only stores it.
    SetMacroName {
        index: u8,
        name: String<MAX_MACRO_NAME>,
    },
    GetLetterRows,
    /// Where the letters sit. The keyboard only stores it, so the configurator
    /// can place another arrangement of letters later.
    SetLetterRows(LetterRows),
    /// Settle a [`SplitSync::Conflict`]: keep this half's keymap on both
    /// halves, or the other half's.
    ResolveSplit {
        keep_this: bool,
    },
    /// The configurator has seen the other half hold the keymap with this
    /// digest, at this revision: the two agree. Refused with `OutOfRange` if
    /// this half holds another keymap by now.
    SplitAgreed {
        digest: u32,
        revision: u32,
    },
    GetMoreWiring,
    /// The groups of switches after the first. Checked together with the
    /// rest of the hardware configuration: no pin may appear twice.
    SetMoreWiring(MoreWiring),
    GetComboOptions,
    /// The layers each combo works on and whether it is a sequence, by the
    /// index of the combo. Send it after [`Request::SetCombos`], which drops
    /// the options of combos that are no longer there. Combos without an
    /// entry have the defaults.
    SetComboOptions(Vec<ComboOptions, MAX_COMBOS>),
    GetDoubles,
    /// Positions that read a switch a second time and are not reported.
    /// Setting the wiring empties the list, so send it after the wiring.
    SetDoubles(Doubles),
    GetIndicators,
    SetIndicators(Indicators),
    GetLayersWith,
    SetLayersWith(LayersWith),
    GetScan,
    /// How the switches are read. Takes effect at once.
    SetScan(ScanConfig),
    /// Pass a request on to the other half of a split over the cable: the
    /// bytes it would get over USB, one whole message (not its reports).
    /// Answered with `Ok` once it is on its way; what the other half sends
    /// back comes as [`Event::Peer`]. Refused with
    /// [`Error::NotConnected`] while the other half is not heard. The other
    /// half refuses wiring detection and [`Request::HoldLow`] this way, as
    /// both would stop it talking over the cable, and a restart into its
    /// bootloader, which only a USB cable reaches.
    Peer(Vec<u8, MAX_PEER_MESSAGE>),
    /// Retired with protocol 27, which refuses it with
    /// [`Error::Unsupported`]; see [`Request::GetPointers`]. Its number
    /// stays taken.
    GetPointing,
    /// One trackball for the board. Retired like [`Request::GetPointing`];
    /// see [`Request::SetPointers`].
    SetPointing(PointingConfig),
    /// The configurator scrolls for the trackball (`true`), or leaves it to
    /// the wheel again. While on, a ball that would turn the wheel is sent
    /// as [`Event::Scroll`] instead, so the computer can scroll by the
    /// pixel; macOS does not take finer steps from the wheel. Ask again at
    /// least every [`HOST_SCROLL_MS`]: without that, and when USB goes, the
    /// keyboard turns the wheel again on its own. Mouse keys always turn the
    /// wheel. Refused over the cable, as only the typing half scrolls.
    HostScroll(bool),
    GetKeyParts,
    /// The second rectangles of keys made of two. Every key must be in the
    /// layout already: send this after [`Request::SetLayout`], which drops
    /// the parts of the keys it replaces.
    SetKeyParts(KeyParts),
    /// Send the firmware's log messages as [`Event::Log`]: first the ones
    /// the keyboard still keeps from before (the newest few dozen, since
    /// it started), then new ones as they come. Refused with
    /// [`Error::Unsupported`] by a port without a log.
    WatchLog(bool),
    GetPower,
    /// The battery of this half and of the other, as far as each is
    /// measured; answered with [`Response::Battery`].
    GetBattery,
    /// How the battery is measured and when the board sleeps. Takes effect
    /// at once; a chip that cannot measure that way refuses with
    /// [`Error::Unsupported`].
    SetPower(PowerConfig),
    GetLightPower,
    /// The pin that switches the light chain's power on when driven high,
    /// as on the Glove80, or none. The firmware switches it on only while
    /// the lights show something.
    SetLightPower(Option<Pin>),
    GetIndicatorLevels,
    /// How bright each indicator in [`Indicators::list`] is when it shows,
    /// by its place there; one without a level here is at full, 255.
    SetIndicatorLevels(Vec<u8, MAX_INDICATORS>),
    /// Look for I2C devices on the free pins, at the addresses of parts
    /// found on keyboards (touchpads, trackballs, displays, pin expanders
    /// and the like): answered with each address that
    /// acknowledges and the pins it answered on. Firmware 0.13.0 asked
    /// every address and so may also list other devices.
    /// Free pins are those not used in the configuration (keys, knobs, the
    /// cable, the lights, the battery, the trackball) and not reserved. The
    /// configurator reserves the pins of the board's own parts (its LED,
    /// power switches), which the firmware does not know otherwise.
    /// Every bus the chip's I2C hardware could run is tried at once, so it
    /// takes about a tenth of a second, during which keys are not read.
    /// Pins are only driven low or let go, as for wiring detection.
    /// Refused with [`Error::Unsupported`] by a chip without a rule for its
    /// I2C pins, and while wiring detection or [`Request::HoldLow`] is on.
    FindSensors,
    GetPointers,
    /// The pointing devices of this board, trackballs and trackpads. Takes
    /// effect at once: each is set up again on its pins. Their pins must be
    /// free like those of the wiring; I2C devices may share two pins, at
    /// different addresses.
    SetPointers(Vec<Pointer, MAX_POINTERS>),
    /// Hold this pattern, on both halves of a split, to play with
    /// [`Request::PlayLightingPattern`]; one playing stops. Not saved.
    LoadLightingPattern(LightingPattern),
    /// Play the pattern loaded, from the start, over the lights of both
    /// halves together.
    PlayLightingPattern,
    StopLightingPattern,
}

/// How long one [`Request::HostScroll`] lasts.
pub const HOST_SCROLL_MS: u64 = 1500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    // `Ok`, `Error` and `Info` keep their places; add new replies at the end.
    Ok,
    Error(Error),
    Info(Info),
    Hardware(HardwareConfig),
    LayerCount(u8),
    Actions(Vec<Action, ACTIONS_PER_CHUNK>),
    HoldTapProfiles(Vec<HoldTapProfile, MAX_HOLD_TAP_PROFILES>),
    Combos(Vec<Combo, MAX_COMBOS>),
    /// `total` is the macro's full length.
    Macro {
        total: u16,
        steps: Vec<MacroStep, MACRO_STEPS_PER_CHUNK>,
    },
    Meta(Meta),
    /// `total` is the number of stored key shapes.
    Layout {
        total: u16,
        keys: Vec<KeyGeometry, LAYOUT_KEYS_PER_CHUNK>,
    },
    SplitStatus(SplitStatus),
    Lighting(LightingConfig),
    LayerColors(Vec<u8, MAX_LAYERS>),
    MacroName(String<MAX_MACRO_NAME>),
    LetterRows(LetterRows),
    MoreWiring(MoreWiring),
    ComboOptions(Vec<ComboOptions, MAX_COMBOS>),
    Doubles(Doubles),
    Indicators(Indicators),
    LayersWith(LayersWith),
    Scan(ScanConfig),
    Pointing(PointingStatus),
    KeyParts(KeyParts),
    Power(PowerConfig),
    /// `other`: the other half of a split, while it is connected.
    Battery {
        this: Option<BatteryLevel>,
        other: Option<BatteryLevel>,
    },
    LightPower(Option<Pin>),
    IndicatorLevels(Vec<u8, MAX_INDICATORS>),
    Sensors(Vec<FoundSensor, MAX_FOUND_SENSORS>),
    Pointers(Vec<PointerStatus, MAX_POINTERS>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// The request could not be decoded.
    Malformed,
    OutOfRange,
    /// A pin does not exist on this chip or is not allowed for wiring.
    UnusablePin(Pin),
    /// A pin is listed as reserved in the hardware configuration.
    ReservedPin(Pin),
    /// The same pin is used twice.
    DuplicatePin(Pin),
    TooManyKeys,
    /// No room left, e.g. for macro steps.
    Full,
    /// The chip cannot do this, e.g. Bluetooth on a chip without a radio or
    /// a serial link on pins that have no serial function.
    Unsupported,
    Storage,
    /// The other half of a split is not heard over the cable, or did not
    /// answer in time.
    NotConnected,
}

/// Sent by the device without a request.
// `Peer` makes every event 520 bytes. Boxing it would need a heap, which the
// firmware does not have, and the variants are fixed by the wire format.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Key {
        pos: u16,
        pressed: bool,
    },
    /// All contacts currently seen, sent whenever the set changes.
    Probe(Vec<Contact, MAX_CONTACTS>),
    /// The pressed key at `pos` took its action from `layer`. Follows the
    /// key's press event, later if a hold-tap had to be decided first.
    Resolved {
        pos: u16,
        layer: u8,
    },
    /// Bitmask of the layers now active. Sent when key watching starts and
    /// whenever it changes.
    Layers(u32),
    /// A message from the other half of a split, in the bytes it would send
    /// over USB: the reply to a [`Request::Peer`], or one of its events
    /// while it was asked that way to watch keys. A request that got no
    /// answer in time is answered here with [`Error::NotConnected`].
    Peer(Vec<u8, MAX_PEER_MESSAGE>),
    /// While [`Request::HostScroll`] is on: what the balls would have turned
    /// the wheel by, in sensor counts with right and down positive like
    /// pointer movement. Movement is summed and sent every few milliseconds.
    Scroll {
        x: i16,
        y: i16,
    },
    /// A message from the firmware's log. `seq` counts up by one with every
    /// message since the keyboard started, so a gap shows how many were
    /// lost: overwritten before they could be sent, or dropped while the
    /// channel to the computer was busy.
    Log {
        seq: u32,
        level: LogLevel,
        text: String<MAX_LOG_TEXT>,
    },
}

/// How much a log message matters, most important first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

/// Everything the device sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceMessage {
    Response(Response),
    Event(Event),
}
