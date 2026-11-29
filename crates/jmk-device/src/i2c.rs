//! Finding I2C devices, such as touchpads, without knowing their pins.
//!
//! I2C has no "who is there?": a device speaks only when it hears its own
//! address, so every address is asked in turn. But all buses can be asked
//! at once. Every pin that could carry a data line (SDA) is driven as one,
//! every pin that could carry a clock (SCL) as one, and at the acknowledge
//! each data pin is read on its own: a device on any data pin and any clock
//! pin sees an ordinary transfer, and the data pin that is pulled low says
//! where it sits. Its clock pin is then found by asking again with only
//! half of the clock pins, and halving that until one is left.
//!
//! Done by hand, so it needs no I2C hardware: like everything else here it
//! only ever drives a pin low or lets it go, and the internal pull-up raises
//! a line that is let go. Each half of a clock period is one
//! [`Pins::settle`], the time a released line needs to rise against the
//! weak pull-up. That makes the clock a few tens of kilohertz, which every
//! device accepts (I2C has no lowest speed), and one address about 1 ms on
//! an RP2040: all of them in about a tenth of a second.

use jmk_proto::{FoundSensor, Pin, Vec, MAX_FOUND_SENSORS};

use crate::pins::{Pins, Pull};

/// The addresses outside this range are reserved by the I2C specification.
const ADDRESSES: core::ops::RangeInclusive<u8> = 0x08..=0x77;
/// How long a device may hold the clock low (clock stretching) before its
/// pin is given up.
const STRETCH_LIMIT_US: u16 = 1000;
const STRETCH_STEP_US: u16 = 10;

/// The devices that answer on the `free` pins (one bit per pin), with data
/// on one of `sda` and the clock on one of `scl`. Leaves every free pin let
/// go, without a pull.
pub(crate) fn find(pins: &mut impl Pins, free: u64, (sda, scl): (u64, u64)) -> Vec<FoundSensor, MAX_FOUND_SENSORS> {
    for pin in each(free) {
        pins.input(pin, Pull::Up);
    }
    pins.settle();
    // A line that stays low when let go is shorted, or held by something
    // that is not an I2C device at rest: no bus.
    let idle = each(free).filter(|pin| pins.read(*pin)).fold(0, |idle, pin| idle | 1 << pin);
    let mut bus = Buses { pins: &mut *pins, sda: idle & sda, scl: idle & scl & !sda };
    let mut found = Vec::new();
    'addresses: for address in ADDRESSES {
        for data in each(bus.ask(address, bus.sda, bus.scl)) {
            let Some(clock) = bus.clock_of(address, data) else { continue };
            if found.push(FoundSensor { address, sda: data, scl: clock }).is_err() {
                break 'addresses;
            }
        }
    }
    for pin in each(free) {
        pins.input(pin, Pull::None);
    }
    found
}

/// The pins whose bits are set in `mask`, lowest first.
fn each(mask: u64) -> impl Iterator<Item = Pin> {
    (0..64).filter(move |pin| mask & 1 << pin != 0)
}

/// Lines that stayed low where they should have risen.
struct Stuck(u64);

/// Groups of data and clock pins driven together. Pins that get stuck are
/// dropped from `sda` and `scl` for the rest of the search.
struct Buses<'a, P: Pins> {
    pins: &'a mut P,
    sda: u64,
    scl: u64,
}

impl<P: Pins> Buses<'_, P> {
    /// The pins of `sda` on which a device acknowledges `address`, with the
    /// clock on `scl`. A pin that gets stuck is dropped and the question
    /// asked again without it.
    fn ask(&mut self, address: u8, sda: u64, scl: u64) -> u64 {
        let (mut sda, mut scl) = (sda, scl);
        loop {
            match self.transfer(address, sda, scl) {
                Ok(acked) => return acked,
                Err(Stuck(lines)) => {
                    self.release(sda | scl);
                    self.sda &= !lines;
                    self.scl &= !lines;
                    sda &= !lines;
                    scl &= !lines;
                    if sda == 0 || scl == 0 {
                        return 0;
                    }
                }
            }
        }
    }

    /// The clock pin of the device at `address` with its data on `data`:
    /// half of the clock pins at a time, until one is left that it answers
    /// on.
    fn clock_of(&mut self, address: u8, data: Pin) -> Option<Pin> {
        let mut left = self.scl;
        while left.count_ones() > 1 {
            let half = each(left).take(left.count_ones() as usize / 2).fold(0, |half, pin| half | 1 << pin);
            left = if self.ask_with_clocks(address, data, half) != 0 { half } else { left & !half };
        }
        let clock = each(left).next()?;
        (self.ask_with_clocks(address, data, 1 << clock) != 0).then_some(clock)
    }

    /// Ask on one data pin with only the clock pins of `scl`. The other
    /// clock pins are held low meanwhile: a device on one of them would
    /// otherwise see the data line change while its clock is high, which
    /// to it are starts and stops, and may hold its clock low in protest
    /// (a Cirque Pinnacle does). While its clock is low it ignores data.
    fn ask_with_clocks(&mut self, address: u8, data: Pin, scl: u64) -> u64 {
        let others = self.scl & !scl;
        self.drive_low(others);
        self.half();
        let acked = self.ask(address, 1 << data, scl);
        self.release(others);
        self.half();
        acked
    }

    /// One write of no bytes to `address`: the data pins that acknowledge.
    fn transfer(&mut self, address: u8, sda: u64, scl: u64) -> Result<u64, Stuck> {
        let low = self.low(scl);
        if low != 0 {
            return Err(Stuck(low));
        }
        if self.low(sda) != 0 {
            // A device cut off in the middle of a byte holds its data line
            // until it has clocked out the rest.
            self.unstick(sda, scl)?;
        }
        self.start(sda, scl);
        let acked = self.write(address << 1, sda, scl)?;
        self.stop(sda, scl)?;
        Ok(acked)
    }

    fn release(&mut self, lines: u64) {
        for pin in each(lines) {
            self.pins.input(pin, Pull::Up);
        }
    }

    fn drive_low(&mut self, lines: u64) {
        for pin in each(lines) {
            self.pins.drive_low(pin);
        }
    }

    /// Those of `lines` that read low.
    fn low(&mut self, lines: u64) -> u64 {
        each(lines).filter(|pin| !self.pins.read(*pin)).fold(0, |low, pin| low | 1 << pin)
    }

    fn half(&mut self) {
        self.pins.settle();
    }

    /// Let the clocks rise, and wait while a device holds one low.
    fn clock_high(&mut self, scl: u64) -> Result<(), Stuck> {
        self.release(scl);
        self.half();
        let mut waited = 0;
        loop {
            let low = self.low(scl);
            if low == 0 {
                return Ok(());
            }
            if waited >= STRETCH_LIMIT_US {
                return Err(Stuck(low));
            }
            self.pins.wait_us(STRETCH_STEP_US);
            waited += STRETCH_STEP_US;
        }
    }

    fn clock_low(&mut self, scl: u64) {
        self.drive_low(scl);
        self.half();
    }

    /// Clock until every data line is let go, then end the transfers they
    /// were in.
    fn unstick(&mut self, sda: u64, scl: u64) -> Result<(), Stuck> {
        for _ in 0..9 {
            self.clock_low(scl);
            self.clock_high(scl)?;
            if self.low(sda) == 0 {
                return self.stop(sda, scl);
            }
        }
        Err(Stuck(self.low(sda)))
    }

    /// All lines are high: data falls while the clock is high.
    fn start(&mut self, sda: u64, scl: u64) {
        self.drive_low(sda);
        self.half();
        self.clock_low(scl);
    }

    /// Data rises while the clock is high.
    fn stop(&mut self, sda: u64, scl: u64) -> Result<(), Stuck> {
        self.clock_low(scl);
        self.drive_low(sda);
        self.half();
        self.clock_high(scl)?;
        self.release(sda);
        self.half();
        Ok(())
    }

    /// Send a byte, most significant bit first: the data lines on which a
    /// device acknowledged it by pulling them low for the ninth clock.
    fn write(&mut self, byte: u8, sda: u64, scl: u64) -> Result<u64, Stuck> {
        for bit in (0..8).rev() {
            if byte >> bit & 1 == 1 {
                self.release(sda);
            } else {
                self.drive_low(sda);
            }
            self.half();
            self.clock_high(scl)?;
            self.clock_low(scl);
        }
        self.release(sda);
        self.half();
        self.clock_high(scl)?;
        let acked = self.low(sda);
        self.clock_low(scl);
        Ok(acked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PINS: usize = 12;
    const ALL: u64 = (1 << PINS) - 1;
    /// As on the RP2040: data on even pins, the clock on odd ones.
    const EVEN: u64 = 0x555 & ALL;
    const RULE: (u64, u64) = (EVEN, ALL & !EVEN);

    /// One I2C device. It follows the I2C rules as far as a write of an
    /// address needs: a start, eight bits read on rising clock edges, and
    /// an acknowledge held low for the ninth clock when the address is its
    /// own.
    struct Chip {
        sda: Pin,
        scl: Pin,
        address: u8,
        /// It holds data low (acknowledge, or `stuck`).
        holds_data: bool,
        /// It holds the clock low.
        holds_clock: bool,
        /// It holds the clock low for good once it sees two starts with no
        /// clock between them, as a Cirque Pinnacle does when its data line
        /// changes while its clock stays high.
        protests: bool,
        starts_unclocked: u8,
        /// Bits read since the start; `None` outside a transfer.
        bits: Option<u8>,
        byte: u8,
        /// Clocks left that it holds data low for, after being cut off in
        /// the middle of a byte.
        stuck: u8,
        last: (bool, bool),
    }

    impl Chip {
        fn new(address: u8, sda: Pin, scl: Pin) -> Self {
            Self {
                sda,
                scl,
                address,
                holds_data: false,
                holds_clock: false,
                protests: false,
                starts_unclocked: 0,
                bits: None,
                byte: 0,
                stuck: 0,
                last: (true, true),
            }
        }
    }

    /// Lines with pull-ups and the devices on them.
    struct Bench {
        chips: std::vec::Vec<Chip>,
        /// The lines the search drives low.
        driven: [bool; PINS],
        /// Lines shorted to ground.
        shorted: [bool; PINS],
    }

    impl Bench {
        fn new(chips: impl IntoIterator<Item = Chip>) -> Self {
            Self { chips: chips.into_iter().collect(), driven: [false; PINS], shorted: [false; PINS] }
        }

        fn line(&self, pin: Pin) -> bool {
            let held = self.chips.iter().any(|chip| (chip.sda == pin && chip.holds_data) || (chip.scl == pin && chip.holds_clock));
            !self.driven[pin as usize] && !self.shorted[pin as usize] && !held
        }

        /// Every device reacts to its two lines as they are now.
        fn step(&mut self) {
            for i in 0..self.chips.len() {
                let (sda, scl) = (self.line(self.chips[i].sda), self.line(self.chips[i].scl));
                let chip = &mut self.chips[i];
                let (last_sda, last_scl) = chip.last;
                if scl && last_scl && last_sda && !sda {
                    chip.bits = Some(0);
                    chip.byte = 0;
                    chip.starts_unclocked = chip.starts_unclocked.saturating_add(1);
                    chip.holds_clock |= chip.protests && chip.starts_unclocked >= 2;
                } else if scl && last_scl && !last_sda && sda {
                    chip.bits = None;
                } else if scl && !last_scl {
                    chip.starts_unclocked = 0;
                    if chip.stuck > 0 {
                        chip.stuck -= 1;
                    } else if let Some(bits) = chip.bits {
                        if bits < 8 {
                            chip.byte = chip.byte << 1 | sda as u8;
                            chip.bits = Some(bits + 1);
                        }
                    }
                } else if !scl && last_scl {
                    if chip.stuck > 0 {
                        chip.holds_data = true;
                    } else if chip.bits == Some(8) && !chip.holds_data {
                        chip.holds_data = chip.byte >> 1 == chip.address;
                        if !chip.holds_data {
                            chip.bits = None;
                        }
                    } else if chip.holds_data {
                        chip.holds_data = false;
                        chip.bits = None;
                    }
                }
                if chip.stuck == 0 && chip.bits.is_none() && !scl {
                    chip.holds_data = false;
                }
                let scl = chip.scl;
                let sda = chip.sda;
                let now = (self.line(sda), self.line(scl));
                self.chips[i].last = now;
            }
        }
    }

    impl Pins for Bench {
        fn usable(&self) -> u64 {
            ALL
        }
        fn input(&mut self, pin: Pin, _pull: Pull) {
            self.driven[pin as usize] = false;
            self.step();
        }
        fn drive_low(&mut self, pin: Pin) {
            self.driven[pin as usize] = true;
            self.step();
        }
        fn drive_high(&mut self, _pin: Pin) {
            unreachable!("I2C never drives a line high");
        }
        fn read(&mut self, pin: Pin) -> bool {
            self.line(pin)
        }
        fn settle(&mut self) {}
    }

    fn found(address: u8, sda: Pin, scl: Pin) -> FoundSensor {
        FoundSensor { address, sda, scl }
    }

    #[test]
    fn finds_a_device_and_its_pins() {
        let mut bench = Bench::new([Chip::new(0x2A, 4, 7)]);
        assert_eq!(find(&mut bench, ALL, RULE), [found(0x2A, 4, 7)]);
        assert_eq!(bench.driven, [false; PINS]);
    }

    #[test]
    fn a_device_upset_by_data_changing_under_a_high_clock_is_found() {
        let mut pinnacle = Chip::new(0x2A, 4, 9);
        pinnacle.protests = true;
        let mut bench = Bench::new([pinnacle]);
        assert_eq!(find(&mut bench, ALL, RULE), [found(0x2A, 4, 9)]);
        assert!(!bench.chips[0].holds_clock);
    }

    #[test]
    fn finds_every_device_on_every_bus() {
        let chips = [Chip::new(0x2A, 4, 7), Chip::new(0x74, 4, 7), Chip::new(0x2A, 10, 1), Chip::new(0x3C, 0, 11)];
        let mut bench = Bench::new(chips);
        let mut all = find(&mut bench, ALL, RULE).to_vec();
        all.sort_by_key(|f| (f.address, f.sda));
        assert_eq!(all, [found(0x2A, 4, 7), found(0x2A, 10, 1), found(0x3C, 0, 11), found(0x74, 4, 7)]);
    }

    #[test]
    fn finds_nothing_on_pins_without_devices() {
        let mut bench = Bench::new([]);
        assert!(find(&mut bench, ALL, RULE).is_empty());
    }

    #[test]
    fn leaves_pins_that_are_not_free_alone() {
        let mut bench = Bench::new([Chip::new(0x2A, 4, 7)]);
        assert!(find(&mut bench, ALL & !(1 << 7), RULE).is_empty());
    }

    #[test]
    fn a_shorted_pin_does_not_hide_a_device() {
        let mut bench = Bench::new([Chip::new(0x2A, 4, 7)]);
        bench.shorted[2] = true;
        bench.shorted[3] = true;
        assert_eq!(find(&mut bench, ALL, RULE), [found(0x2A, 4, 7)]);
    }

    #[test]
    fn a_clock_held_low_hides_only_its_own_bus() {
        let mut held = Chip::new(0x50, 2, 3);
        held.holds_clock = true;
        let mut bench = Bench::new([held, Chip::new(0x2A, 4, 7)]);
        assert_eq!(find(&mut bench, ALL, RULE), [found(0x2A, 4, 7)]);
    }

    #[test]
    fn a_device_that_starts_stretching_the_clock_is_given_up() {
        // Its clock only goes low once the search has begun.
        let mut bench = Bench::new([Chip::new(0x2A, 4, 7), Chip::new(0x10, 2, 9)]);
        let mut seen = 0;
        let found_all = {
            struct Stretching<'a>(&'a mut Bench, &'a mut usize);
            impl Pins for Stretching<'_> {
                fn usable(&self) -> u64 {
                    ALL
                }
                fn input(&mut self, pin: Pin, pull: Pull) {
                    self.0.input(pin, pull)
                }
                fn drive_low(&mut self, pin: Pin) {
                    *self.1 += 1;
                    if *self.1 == 50 {
                        self.0.chips[1].holds_clock = true;
                    }
                    self.0.drive_low(pin)
                }
                fn drive_high(&mut self, pin: Pin) {
                    self.0.drive_high(pin)
                }
                fn read(&mut self, pin: Pin) -> bool {
                    self.0.read(pin)
                }
                fn settle(&mut self) {}
            }
            find(&mut Stretching(&mut bench, &mut seen), ALL, RULE)
        };
        assert_eq!(found_all, [found(0x2A, 4, 7)]);
    }
}
