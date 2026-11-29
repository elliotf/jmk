use jmk_proto::{Battery, BatteryLevel, LinkConfig, Pin};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
    None,
    Up,
    Down,
}

/// Run-time access to GPIOs by number, and to the light chain. The only way
/// this crate ever drives a pin is low, and only pins the hardware
/// configuration names; the one exception is the pin of a plain light. The
/// light chain's data pin belongs to the port.
pub trait Pins {
    /// Bit n is set if GPIO n may be used for keyboard wiring.
    fn usable(&self) -> u64;
    fn input(&mut self, pin: Pin, pull: Pull);
    fn drive_low(&mut self, pin: Pin);
    /// Only for the pin of a plain light, and for matrix lines the scan
    /// configuration asks to hold high; see
    /// [`jmk_proto::ScanConfig::drive_idle_high`].
    fn drive_high(&mut self, pin: Pin);
    /// True if the pin reads high.
    fn read(&mut self, pin: Pin) -> bool;
    /// Whether this chip can run a split link as described. Called before a
    /// hardware configuration is accepted.
    fn supports_link(&self, _link: &LinkConfig) -> bool {
        false
    }
    /// Whether the battery can be measured this way.
    fn supports_battery(&self, battery: &Battery) -> bool {
        *battery == Battery::None
    }
    /// This board's battery as last measured the configured way; `None`
    /// while it is not measured.
    fn battery(&self, _battery: &Battery) -> Option<BatteryLevel> {
        None
    }
    /// The other half's battery as it reported it, `None` while it is away
    /// or not measured; called on every tick. A port with a radio reports
    /// the lower of the two levels to its hosts.
    fn other_battery(&mut self, _level: Option<BatteryLevel>) {}
    /// The pins that can carry an I2C bus's data line (SDA) and those that
    /// can carry its clock (SCL), one bit per pin, as the chip's I2C
    /// hardware allows; `None` on a chip without such a rule. Used to look
    /// for I2C devices; see [`jmk_proto::Request::FindSensors`].
    fn i2c_pins(&self) -> Option<(u64, u64)> {
        None
    }
    /// Whether a light chain can be run from this pin.
    fn supports_lights(&self, _pin: Pin) -> bool {
        false
    }
    /// Send colours down the light chain, three bytes per light in the
    /// chain's own colour order. The port sets the chain up at start from
    /// the saved configuration and ignores this if there is none.
    fn show_lights(&mut self, _colors: &[[u8; 3]]) {}
    /// The pin for the lights or the pins for the cable changed, and the
    /// port's drivers have let go of the old ones: make them usable for
    /// wiring again. They are set up as inputs right after.
    fn reclaim(&mut self) {}
    /// Wait for levels to settle after a pin changed (a few microseconds).
    fn settle(&mut self);
    /// Wait about this many microseconds. Ports with a timer should say so;
    /// this stand-in counts in [`settle`](Self::settle)s, assumed to be 30 µs.
    fn wait_us(&mut self, us: u16) {
        for _ in 0..us.div_ceil(30) {
            self.settle();
        }
    }
}

pub(crate) fn is_usable(pins: &impl Pins, pin: Pin) -> bool {
    pin < 64 && pins.usable() & (1 << pin) != 0
}
