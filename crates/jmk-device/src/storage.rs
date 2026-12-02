//! Saves the configuration to flash.
//!
//! Two slots are written alternately, so a power cut during a save leaves the
//! previous configuration intact. Each slot holds a header (magic, sequence
//! number, length, CRC-32) followed by the postcard-encoded configuration.
//!
//! The magic says the format. This firmware writes "JMK2" and reads it and
//! the first format, "JMK1" (see [`jmk1`]), which it turns into JMK2 with its
//! next save. Firmware that only knows JMK1 finds no save in a JMK2 slot and
//! starts from defaults, until something new enough saves again.

mod jmk1;

use embedded_storage::nor_flash::NorFlash;
use heapless::Vec;
use jmk_core::{
    Combo,
    ComboOptions,
};
use jmk_proto::{
    Doubles,
    HardwareConfig,
    Indicators,
    KeyParts,
    LayersWith,
    LightingConfig,
    Pin,
    Pointer,
    PowerConfig,
    ScanConfig,
    MAX_COMBOS,
    MAX_INDICATORS,
    MAX_KEYS,
    MAX_POINTERS,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::config::{
    parts_fit,
    Config,
};

pub(crate) const SLOT_SIZE: u32 = 16 * 1024;
/// Flash the storage region needs. Must start on an erase boundary.
pub const STORAGE_SIZE: u32 = 2 * SLOT_SIZE;
const HEADER: usize = 16;
/// The format this firmware writes.
const MAGIC: u32 = 0x324B_4D4A; // "JMK2"
/// The first format, still read.
const MAGIC_JMK1: u32 = 0x314B_4D4A; // "JMK1"

pub struct Storage<F> {
    flash: F,
    /// Offset of the region within the flash driver's address space.
    base: u32,
    buf: &'static mut [u8; SLOT_SIZE as usize],
    /// Slot and sequence number of the newest valid save.
    current: Option<(u32, u32)>,
}

#[derive(Debug)]
pub struct StorageError;

impl<F: NorFlash> Storage<F> {
    pub fn new(flash: F, base: u32, buf: &'static mut [u8; SLOT_SIZE as usize]) -> Self {
        Self { flash, base, buf, current: None }
    }

    /// Load the newest valid save into `config`. Returns false if there is
    /// none; `config` then holds the defaults.
    pub fn load(&mut self, config: &mut Config) -> bool {
        let mut newest: Option<(u32, u32)> = None;
        for slot in 0..2 {
            if let Some(seq) = self.read_slot(slot) {
                if newest.is_none_or(|(_, s)| seq > s) {
                    newest = Some((slot, seq));
                }
            }
        }
        self.current = newest;
        let Some((slot, _)) = newest else { return false };
        // The buffer holds whichever slot was checked last, so read again.
        if self.read_slot(slot).is_none() {
            return false;
        }
        let word = |i: usize| u32::from_le_bytes(bytes(&self.buf[..], i));
        let (magic, len) = (word(0), word(8) as usize);
        let payload = &self.buf[HEADER..HEADER + len];
        let loaded = if magic == MAGIC { decode(payload, config) } else { jmk1::decode(payload, config) }.is_some();
        if !loaded {
            // A save from an incompatible version may have been half applied.
            config.reset();
        }
        loaded
    }

    pub fn save(&mut self, config: &Config) -> Result<(), StorageError> {
        let (slot, seq) = match self.current {
            Some((slot, seq)) => (1 - slot, seq.wrapping_add(1)),
            None => (0, 1),
        };
        let (header, payload) = self.buf.split_at_mut(HEADER);
        let len = encode(config, payload).ok_or(StorageError)?;
        header[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&seq.to_le_bytes());
        header[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        header[12..16].copy_from_slice(&crc32(&payload[..len]).to_le_bytes());

        let start = self.base + slot * SLOT_SIZE;
        self.flash.erase(start, start + SLOT_SIZE).map_err(|_| StorageError)?;
        let total = (HEADER + len).next_multiple_of(F::WRITE_SIZE.max(4));
        self.flash.write(start, &self.buf[..total]).map_err(|_| StorageError)?;
        self.current = Some((slot, seq));
        Ok(())
    }

    /// Memory to work in between saves. A save overwrites it.
    pub(crate) fn scratch(&mut self) -> &mut [u8] {
        &mut self.buf[..]
    }

    pub fn erase(&mut self) -> Result<(), StorageError> {
        self.current = None;
        self.flash.erase(self.base, self.base + STORAGE_SIZE).map_err(|_| StorageError)
    }

    /// Read a slot into the buffer. Returns its sequence number if valid.
    fn read_slot(&mut self, slot: u32) -> Option<u32> {
        let start = self.base + slot * SLOT_SIZE;
        self.flash.read(start, &mut self.buf[..HEADER]).ok()?;
        let word = |i: usize| u32::from_le_bytes(bytes(&self.buf[..], i));
        let (magic, seq, len, crc) = (word(0), word(4), word(8) as usize, word(12));
        if !matches!(magic, MAGIC | MAGIC_JMK1) || len > self.buf.len() - HEADER {
            return None;
        }
        self.flash.read(start + HEADER as u32, &mut self.buf[HEADER..HEADER + len]).ok()?;
        (crc32(&self.buf[HEADER..HEADER + len]) == crc).then_some(seq)
    }
}

/// The settings in the order a JMK2 save holds them. A setting added later
/// goes at the end, and [`decode`] gives it its default when a save ends
/// before it, as JMK1 did.
fn encode(config: &Config, buf: &mut [u8]) -> Option<usize> {
    fn put<T: Serialize>(buf: &mut [u8], used: &mut usize, value: &T) -> Option<()> {
        *used += postcard::to_slice(value, &mut buf[*used..]).ok()?.len();
        Some(())
    }
    let mut used = 0;
    put(buf, &mut used, &config.hardware)?;
    put(buf, &mut used, &config.layer_count)?;
    put(buf, &mut used, &config.profiles)?;
    put(buf, &mut used, &config.combos)?;
    put(buf, &mut used, &config.combo_options)?;
    put(buf, &mut used, &config.meta)?;
    put(buf, &mut used, &config.layout)?;
    put(buf, &mut used, &config.key_parts)?;
    put(buf, &mut used, &config.macro_ends)?;
    put(buf, &mut used, &config.macro_steps)?;
    put(buf, &mut used, &config.macro_names)?;
    for layer in &config.actions[..config.layer_count as usize] {
        for action in layer {
            put(buf, &mut used, action)?;
        }
    }
    put(buf, &mut used, &config.layer_colors)?;
    put(buf, &mut used, &config.layers_with)?;
    put(buf, &mut used, &config.letter_rows)?;
    put(buf, &mut used, &config.revision)?;
    put(buf, &mut used, &config.base)?;
    put(buf, &mut used, &config.more_wiring)?;
    put(buf, &mut used, &config.doubles)?;
    put(buf, &mut used, &config.scan)?;
    put(buf, &mut used, &config.lighting)?;
    put(buf, &mut used, &config.light_power)?;
    put(buf, &mut used, &config.indicators)?;
    put(buf, &mut used, &config.indicator_levels)?;
    put(buf, &mut used, &config.power)?;
    put(buf, &mut used, &config.pointers)?;
    Some(used)
}

/// Read a JMK2 save into `config`. Only what the firmware would accept over
/// USB counts as a save it wrote.
fn decode(mut bytes: &[u8], config: &mut Config) -> Option<()> {
    let hardware: HardwareConfig = take(&mut bytes)?;
    let layer_count: u8 = take(&mut bytes)?;
    if layer_count == 0 || layer_count as usize > config.actions.len() {
        return None;
    }
    let profiles = take(&mut bytes)?;
    let combos: Vec<Combo, MAX_COMBOS> = take(&mut bytes)?;
    let combo_options: Vec<ComboOptions, MAX_COMBOS> = take(&mut bytes)?;
    config.meta = take(&mut bytes)?;
    config.layout = take(&mut bytes)?;
    let key_parts: KeyParts = take(&mut bytes)?;
    config.macro_ends = take(&mut bytes)?;
    config.macro_steps = take(&mut bytes)?;
    config.macro_names = take(&mut bytes)?;
    for layer in &mut config.actions[..layer_count as usize] {
        for action in layer.iter_mut().take(MAX_KEYS) {
            *action = take(&mut bytes)?;
        }
    }
    config.layer_colors = take(&mut bytes)?;
    let layers_with: LayersWith = take(&mut bytes)?;
    config.letter_rows = take(&mut bytes)?;
    config.revision = take(&mut bytes)?;
    config.base = take(&mut bytes)?;
    config.more_wiring = take(&mut bytes)?;
    let doubles: Doubles = take(&mut bytes)?;
    let scan: ScanConfig = take(&mut bytes)?;
    let lighting: LightingConfig = take(&mut bytes)?;
    let light_power: Option<Pin> = take(&mut bytes)?;
    let indicators: Indicators = take(&mut bytes)?;
    let indicator_levels: Vec<u8, MAX_INDICATORS> = take(&mut bytes)?;
    let power: PowerConfig = take(&mut bytes)?;
    let pointers: Vec<Pointer, MAX_POINTERS> = take(&mut bytes)?;
    let fits = combo_options.len() <= combos.len()
        && parts_fit(&key_parts, config.layout.len())
        && scan_fits(&scan)
        && power_fits(&power)
        && pointers_fit(&pointers);
    if !fits || !bytes.is_empty() {
        return None;
    }
    config.hardware = hardware;
    config.layer_count = layer_count;
    config.profiles = profiles;
    config.combos = combos;
    config.combo_options = combo_options;
    config.key_parts = key_parts;
    config.layers_with = layers_with;
    config.doubles = doubles;
    config.scan = scan;
    config.lighting = lighting;
    config.light_power = light_power;
    config.indicators = indicators;
    config.indicator_levels = indicator_levels;
    config.power = power;
    config.pointers = pointers;
    Some(())
}

pub(super) fn take<T: DeserializeOwned>(bytes: &mut &[u8]) -> Option<T> {
    let (value, rest) = postcard::take_from_bytes(bytes).ok()?;
    *bytes = rest;
    Some(value)
}

/// Whether the firmware would accept these scan settings over USB.
pub(super) fn scan_fits(scan: &ScanConfig) -> bool {
    let ascending = scan.inverted.windows(2).all(|pair| pair[0] < pair[1]);
    let fits = scan.inverted.last().is_none_or(|pos| (*pos as usize) < MAX_KEYS);
    ascending && fits && scan.settle_us <= ScanConfig::MAX_SETTLE_US
}

/// Whether the firmware would accept these pointing devices' settings over USB.
pub(crate) fn pointers_fit(pointers: &[Pointer]) -> bool {
    pointers.iter().all(|pointer| (50..=16_000).contains(&pointer.cpi) && pointer.scroll_counts > 0)
}

/// Whether the firmware would accept this wait before sleeping over USB.
pub(super) fn power_fits(power: &PowerConfig) -> bool {
    power.sleep_after_min <= PowerConfig::MAX_SLEEP_AFTER_MIN
}

/// The `N` bytes of `from` that start at `at`. The places are fixed, so the
/// slice is always long enough.
fn bytes<const N: usize>(from: &[u8], at: usize) -> [u8; N] {
    core::array::from_fn(|i| from[at + i])
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (!(crc & 1)).wrapping_add(1));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::boxed::Box;
    use std::vec;

    use embedded_storage::nor_flash::{
        ErrorType,
        NorFlashError,
        NorFlashErrorKind,
        ReadNorFlash,
    };
    use jmk_core::Action;
    use jmk_proto::{
        PointerWiring,
        SensorWiring,
    };

    use super::*;

    fn sample() -> Box<Config> {
        let mut config = Box::new(Config::new());
        config.meta.name.push_str("sample").unwrap();
        config.combos.push(Combo { keys: [1, 2].into_iter().collect(), action: Action::NONE, timeout_ms: 40 }).unwrap();
        config.combo_options.push(ComboOptions { layers: 5, sequence: true }).unwrap();
        config.scan = ScanConfig { inverted: [4, 9, 14].into_iter().collect(), settle_us: 150, drive_idle_high: true };
        config.doubles.push(7).unwrap();
        config.light_power = Some(21);
        config.indicator_levels = [40, 255].into_iter().collect();
        config.power = PowerConfig { battery: jmk_proto::Battery::Vddh, sleep_after_min: 15 };
        let ball = Pointer::new(PointerWiring::Pmw33xx(SensorWiring { sck: 26, mosi: 27, miso: 24, cs: 25 }));
        let pad = Pointer { scroll: true, ..Pointer::new(PointerWiring::Cirque { sda: 14, scl: 15 }) };
        config.pointers = [ball, pad].into_iter().collect();
        config
    }

    /// The parts of two configurations a save keeps.
    fn same(a: &Config, b: &Config) {
        assert_eq!(
            (&a.hardware, a.layer_count, &a.combos, &a.combo_options, &a.meta),
            (&b.hardware, b.layer_count, &b.combos, &b.combo_options, &b.meta)
        );
        assert_eq!(
            (&a.scan, &a.doubles, a.light_power, &a.indicator_levels, &a.power),
            (&b.scan, &b.doubles, b.light_power, &b.indicator_levels, &b.power)
        );
        assert_eq!(a.pointers, b.pointers);
    }

    #[test]
    fn a_jmk2_save_reads_back_whole() {
        let mut buf = vec![0u8; SLOT_SIZE as usize];
        let config = sample();
        let len = encode(&config, &mut buf).unwrap();
        let mut loaded = Box::new(Config::new());
        assert!(decode(&buf[..len], &mut loaded).is_some());
        same(&loaded, &config);
        // Cut short, or with something the firmware would refuse, it is no save.
        assert!(decode(&buf[..len - 1], &mut Box::new(Config::new())).is_none());
    }

    /// Flash in memory, erased to 0xFF.
    struct Memory(std::vec::Vec<u8>);

    #[derive(Debug)]
    struct Never;
    impl NorFlashError for Never {
        fn kind(&self) -> NorFlashErrorKind {
            NorFlashErrorKind::Other
        }
    }
    impl ErrorType for Memory {
        type Error = Never;
    }
    impl ReadNorFlash for Memory {
        const READ_SIZE: usize = 1;
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Never> {
            bytes.copy_from_slice(&self.0[offset as usize..offset as usize + bytes.len()]);
            Ok(())
        }
        fn capacity(&self) -> usize {
            self.0.len()
        }
    }
    impl NorFlash for Memory {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = 4096;
        fn erase(&mut self, from: u32, to: u32) -> Result<(), Never> {
            self.0[from as usize..to as usize].fill(0xFF);
            Ok(())
        }
        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Never> {
            self.0[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
            Ok(())
        }
    }

    fn storage() -> Storage<Memory> {
        let buf = Box::leak(Box::new([0u8; SLOT_SIZE as usize]));
        Storage::new(Memory(vec![0xFF; STORAGE_SIZE as usize]), 0, buf)
    }

    /// Put a JMK1 save into slot 0, as older firmware wrote it.
    fn write_jmk1(storage: &mut Storage<Memory>, config: &Config) {
        let mut payload = vec![0u8; SLOT_SIZE as usize];
        let len = jmk1::encode(config, &mut payload).unwrap();
        let mut slot = std::vec::Vec::new();
        slot.extend_from_slice(&MAGIC_JMK1.to_le_bytes());
        slot.extend_from_slice(&1u32.to_le_bytes());
        slot.extend_from_slice(&(len as u32).to_le_bytes());
        slot.extend_from_slice(&crc32(&payload[..len]).to_le_bytes());
        slot.extend_from_slice(&payload[..len]);
        storage.flash.0[..slot.len()].copy_from_slice(&slot);
    }

    #[test]
    fn a_jmk1_save_loads_and_the_next_save_is_jmk2() {
        let mut storage = storage();
        let config = sample();
        write_jmk1(&mut storage, &config);
        let mut loaded = Box::new(Config::new());
        assert!(storage.load(&mut loaded));
        same(&loaded, &config);

        storage.save(&loaded).unwrap();
        // The new save went into the other slot, in the new format, and wins.
        assert_eq!(&storage.flash.0[SLOT_SIZE as usize..SLOT_SIZE as usize + 4], &MAGIC.to_le_bytes());
        let mut again = Box::new(Config::new());
        assert!(storage.load(&mut again));
        same(&again, &config);
    }

    #[test]
    fn an_empty_flash_has_no_save() {
        assert!(!storage().load(&mut Box::new(Config::new())));
    }
}
