//! An I2C bus scan done by hand on two pins, to check a sensor's wiring
//! before it is set up. Slow, but it needs no I2C hardware and runs on
//! every chip: like everything else here it only ever drives a pin low or
//! lets it go, and the internal pull-up raises a line that is let go.
//!
//! Each half of a clock period is one [`Pins::settle`], the time a released
//! line needs to rise against the weak internal pull-up. That makes the
//! clock a few tens of kilohertz at most, which every device accepts: I2C
//! has no lowest speed.

use jmk_proto::{Error, Pin, Vec, MAX_I2C_DEVICES};

use crate::pins::{Pins, Pull};

/// The addresses outside this range are reserved by the I2C specification.
const ADDRESSES: core::ops::RangeInclusive<u8> = 0x08..=0x77;
/// How long a device may hold the clock low (clock stretching) before the
/// bus counts as stuck.
const STRETCH_LIMIT_US: u16 = 1000;
const STRETCH_STEP_US: u16 = 10;

/// The addresses that acknowledge a write of no bytes. Leaves both pins let
/// go, with their pull-ups on.
pub(crate) fn scan(pins: &mut impl Pins, sda: Pin, scl: Pin) -> Result<Vec<u8, MAX_I2C_DEVICES>, Error> {
    let mut bus = Bus { pins, sda, scl };
    bus.release(sda);
    bus.release(scl);
    bus.half();
    if !bus.pins.read(scl) {
        return Err(Error::HeldLow(scl));
    }
    if !bus.pins.read(sda) {
        // A device cut off in the middle of sending a byte holds the data
        // line until it has clocked out the rest.
        bus.unstick()?;
    }
    let mut found = Vec::new();
    for address in ADDRESSES {
        bus.start();
        let acked = bus.write(address << 1)?;
        bus.stop()?;
        if acked && found.push(address).is_err() {
            break;
        }
    }
    Ok(found)
}

struct Bus<'a, P: Pins> {
    pins: &'a mut P,
    sda: Pin,
    scl: Pin,
}

impl<P: Pins> Bus<'_, P> {
    fn release(&mut self, pin: Pin) {
        self.pins.input(pin, Pull::Up);
    }

    fn half(&mut self) {
        self.pins.settle();
    }

    /// Let the clock rise, and wait while a device holds it low.
    fn clock_high(&mut self) -> Result<(), Error> {
        self.release(self.scl);
        self.half();
        let mut waited = 0;
        while !self.pins.read(self.scl) {
            if waited >= STRETCH_LIMIT_US {
                return Err(Error::HeldLow(self.scl));
            }
            self.pins.wait_us(STRETCH_STEP_US);
            waited += STRETCH_STEP_US;
        }
        Ok(())
    }

    fn clock_low(&mut self) {
        self.pins.drive_low(self.scl);
        self.half();
    }

    /// Clock until the device lets go of the data line, then end the
    /// transfer it was in.
    fn unstick(&mut self) -> Result<(), Error> {
        for _ in 0..9 {
            self.clock_low();
            self.clock_high()?;
            if self.pins.read(self.sda) {
                return self.stop();
            }
        }
        Err(Error::HeldLow(self.sda))
    }

    /// Both lines are high: data falls while the clock is high.
    fn start(&mut self) {
        self.pins.drive_low(self.sda);
        self.half();
        self.clock_low();
    }

    /// The clock is low: data rises while the clock is high.
    fn stop(&mut self) -> Result<(), Error> {
        self.pins.drive_low(self.sda);
        self.half();
        self.clock_high()?;
        self.release(self.sda);
        self.half();
        Ok(())
    }

    /// Send a byte, most significant bit first; true if a device
    /// acknowledged it by pulling data low for the ninth clock.
    fn write(&mut self, byte: u8) -> Result<bool, Error> {
        for bit in (0..8).rev() {
            if byte >> bit & 1 == 1 {
                self.release(self.sda);
            } else {
                self.pins.drive_low(self.sda);
            }
            self.half();
            self.clock_high()?;
            self.clock_low();
        }
        self.release(self.sda);
        self.half();
        self.clock_high()?;
        let acked = !self.pins.read(self.sda);
        self.clock_low();
        Ok(acked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDA: Pin = 0;
    const SCL: Pin = 1;

    /// Two lines with pull-ups, and one device that answers at an address.
    /// It follows the I2C rules as far as a write of an address needs: a
    /// start, eight bits read on rising clock edges, and an acknowledge
    /// held low for the ninth clock when the address is its own.
    struct Bench {
        address: u8,
        /// The lines the scan drives low.
        driven: [bool; 2],
        /// The device holds data low (acknowledge, or `stuck`).
        holds_data: bool,
        /// The device holds the clock low.
        holds_clock: bool,
        /// Bits read since the start; `None` outside a transfer.
        bits: Option<u8>,
        byte: u8,
        /// Clocks left that the device holds data low for, after being cut
        /// off in the middle of a byte.
        stuck: u8,
        /// Starts the device has seen.
        starts: usize,
        last: (bool, bool),
    }

    impl Bench {
        fn new(address: u8) -> Self {
            Self {
                address,
                driven: [false; 2],
                holds_data: false,
                holds_clock: false,
                bits: None,
                byte: 0,
                stuck: 0,
                starts: 0,
                last: (true, true),
            }
        }

        fn line(&self, pin: Pin) -> bool {
            let held = if pin == SDA { self.holds_data } else { self.holds_clock };
            !self.driven[pin as usize] && !held
        }

        /// React to the lines as they are now.
        fn step(&mut self) {
            let (sda, scl) = (self.line(SDA), self.line(SCL));
            let (last_sda, last_scl) = self.last;
            if scl && last_scl && last_sda && !sda {
                self.starts += 1;
                self.bits = Some(0);
                self.byte = 0;
            } else if scl && last_scl && !last_sda && sda {
                self.bits = None;
            } else if scl && !last_scl {
                if self.stuck > 0 {
                    self.stuck -= 1;
                } else if let Some(bits) = self.bits {
                    if bits < 8 {
                        self.byte = self.byte << 1 | sda as u8;
                        self.bits = Some(bits + 1);
                    }
                }
            } else if !scl && last_scl {
                if self.stuck > 0 {
                    self.holds_data = true;
                } else if self.bits == Some(8) && !self.holds_data {
                    self.holds_data = self.byte >> 1 == self.address;
                    if !self.holds_data {
                        self.bits = None;
                    }
                } else if self.holds_data {
                    self.holds_data = false;
                    self.bits = None;
                }
            }
            if self.stuck == 0 && self.bits.is_none() && !self.line(SCL) {
                self.holds_data = false;
            }
            self.last = (self.line(SDA), self.line(SCL));
        }
    }

    impl Pins for Bench {
        fn usable(&self) -> u64 {
            0b11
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

    #[test]
    fn finds_the_device_that_answers() {
        let mut bench = Bench::new(0x2A);
        assert_eq!(scan(&mut bench, SDA, SCL).unwrap(), [0x2A]);
        assert_eq!(bench.starts, ADDRESSES.count());
        assert_eq!(bench.driven, [false, false]);
    }

    #[test]
    fn finds_nothing_on_an_empty_bus() {
        let mut bench = Bench::new(0x7F);
        assert!(scan(&mut bench, SDA, SCL).unwrap().is_empty());
    }

    #[test]
    fn a_clock_held_low_is_reported() {
        let mut bench = Bench::new(0x2A);
        bench.holds_clock = true;
        assert_eq!(scan(&mut bench, SDA, SCL), Err(Error::HeldLow(SCL)));
    }

    #[test]
    fn a_device_cut_off_mid_byte_is_clocked_free() {
        let mut bench = Bench::new(0x2A);
        bench.holds_data = true;
        bench.stuck = 3;
        assert_eq!(scan(&mut bench, SDA, SCL).unwrap(), [0x2A]);
    }

    #[test]
    fn data_shorted_to_ground_is_reported() {
        let mut bench = Bench::new(0x2A);
        bench.holds_data = true;
        bench.stuck = u8::MAX;
        assert_eq!(scan(&mut bench, SDA, SCL), Err(Error::HeldLow(SDA)));
    }
}
