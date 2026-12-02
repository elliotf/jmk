//! The main loop: scan every millisecond, answer the configurator.

use embassy_futures::select::{
    select,
    Either,
};
use embassy_futures::yield_now;
use embassy_time::{
    Duration,
    Instant,
    Ticker,
    Timer,
};
use embedded_storage::nor_flash::NorFlash;
use jmk_core::{
    Millis,
    Output,
};
use jmk_device::{
    Device,
    HostState,
    Link,
    Pins,
    WakePlan,
};
use jmk_proto::frame::{
    self,
    Assembler,
};
use jmk_proto::{
    DeviceMessage,
    Error,
    Event,
    Pointer,
    Request,
    Response,
    MAX_POINTERS,
};

use crate::queue::ConfigQueues;
use crate::wiring::{
    Pointers,
    Wiring,
};

/// When a port may switch the chip off to save its battery.
pub struct Sleep {
    /// After this long without a key going down or up on either half, in
    /// place of the configured time: for trying sleep without waiting.
    pub after_ms: Option<Millis>,
    /// Whether it may now, e.g. not while it gets power over USB.
    pub allowed: fn() -> bool,
    /// Set the pins as the plan says and switch off; a key wakes the chip
    /// with a reset. Not called for wiring that cannot wake it.
    pub enter: fn(&WakePlan) -> !,
}

/// What differs from chip to chip around the main loop.
pub struct Chip<W: FnMut(), H: Fn() -> HostState> {
    /// Called on every pass, so a watchdog started by the port resets the
    /// chip if the loop stops and a hang never needs a hand on the board.
    /// Saving to flash blocks one pass for a few hundred milliseconds; the
    /// timeout must allow for that.
    pub feed_watchdog: W,
    /// What the computer is doing right now; of two connected halves the
    /// one with a computer types, also while it sleeps.
    pub host: H,
    /// Restart; true for the bootloader.
    pub reboot: fn(bool) -> !,
    /// With this the chip switches off when idle.
    pub sleep: Option<Sleep>,
}

/// Run the keyboard forever.
///
/// The port's tasks for the cable and the lights must run next to this one
/// in the same `join`, and follow `wiring` as described there.
pub async fn run<P: Pins, F: NorFlash>(
    device: &mut Device<'_, P, F>,
    mut out: impl Output,
    mut link: impl Link,
    config: &ConfigQueues,
    wiring: &Wiring,
    chip: Chip<impl FnMut(), impl Fn() -> HostState>,
) -> ! {
    let Chip { mut feed_watchdog, host, reboot, sleep } = chip;
    let send = |message: &DeviceMessage| {
        // If the configurator is not reading, messages are dropped and it
        // has to ask again.
        let _ = frame::encode(message, |report| {
            let _ = config.to_host.try_send(*report);
        });
    };
    let mut ticker = Ticker::every(Duration::from_millis(1));
    let mut assembler = Assembler::new();
    let mut reboot_at: Option<(Instant, bool)> = None;
    let pointers = |device: &Device<'_, P, F>| -> Pointers { device.pointers().iter().copied().collect() };
    wiring.set_link(device.hardware().split.link());
    wiring.set_light(device.lighting().pin);
    wiring.set_pointers(pointers(device));
    let mut wired = (device.hardware().split.link(), device.lighting().pin);
    // The pointers as the drivers were last set up with them.
    let mut running = pointers(device);
    wiring.set_battery(device.power().battery);
    let mut battery = device.power().battery;
    // The number of the next log message to send, while someone listens.
    let mut log_from: Option<u32> = None;
    let (major, minor, patch) = jmk_proto::FIRMWARE_VERSION;
    log::info!("firmware {major}.{minor}.{patch} started, protocol {}", jmk_proto::PROTOCOL_VERSION);
    loop {
        feed_watchdog();
        // If a pass overruns its millisecond the ticker is ready again at
        // once; yielding keeps USB and the other futures running.
        yield_now().await;
        // A waiting request goes first: with a slow scan (sensor keys that
        // need long to settle) the ticker is always ready, and the
        // configurator would never get an answer.
        match select(config.from_host.receive(), ticker.next()).await {
            Either::Second(()) => {
                let now = Instant::now();
                device.set_host(host());
                device.set_locks(crate::usb::locks());
                device.set_fine_wheel(crate::usb::fine_wheel());
                for index in 0..MAX_POINTERS {
                    let (x, y) = wiring.take_motion(index);
                    device.add_motion(index, x, y);
                }
                device.set_sensor_buttons(wiring.buttons());
                device.set_found(wiring.found());
                device.poll(now.as_millis(), &mut out, &mut link, |event| send(&DeviceMessage::Event(event)));
                if let Some((at, bootloader)) = reboot_at {
                    if now >= at {
                        reboot(bootloader);
                    }
                }
                if let Some(sleep) = &sleep {
                    let configured = device.power().sleep_after_min as Millis * 60_000;
                    let after = sleep.after_ms.unwrap_or(configured);
                    if after != 0 && device.idle_ms() >= after && device.keys_released() && (sleep.allowed)() {
                        if let Some(plan) = device.wake_plan() {
                            device.before_sleep();
                            (sleep.enter)(&plan);
                        }
                    }
                }
                // Only while nothing else waits to go to the computer, so a
                // log message never takes room a reply needs.
                if let (Some(from), true) = (&mut log_from, config.to_host.is_empty()) {
                    if let Some(entry) = crate::logger::entry(*from) {
                        *from = entry.seq.wrapping_add(1);
                        send(&DeviceMessage::Event(Event::Log {
                            seq: entry.seq,
                            level: entry.level,
                            text: entry.text,
                        }));
                    }
                }
            }
            Either::First(report) => {
                let Some(request) = assembler.push::<Request>(&report) else { continue };
                let response = match request {
                    Ok(Request::WatchLog(on)) => {
                        log_from = on.then_some(0);
                        Response::Ok
                    }
                    Ok(request) => device.handle(request, &mut out),
                    Err(_) => Response::Error(Error::Malformed),
                };
                send(&DeviceMessage::Response(response));
            }
        }
        // A request changes these, from the computer or passed on by the
        // other half over the cable.
        if device.power().battery != battery {
            battery = device.power().battery;
            wiring.set_battery(battery);
        }
        let now = (device.hardware().split.link(), device.lighting().pin);
        if now != wired {
            if now.0 != wired.0 {
                wiring.set_link(now.0);
            }
            if now.1 != wired.1 {
                // The chain on the old pin keeps its colours: it gets dark
                // ones while its driver still has it. A whole chain goes
                // out in under 6 ms, after the one that may be on its way.
                if device.darken_lights() {
                    Timer::after_millis(15).await;
                }
                wiring.set_light(now.1);
            }
            wired = now;
            // The drivers let go of their old pins during this
            // pause. One of them may be wired to a key now.
            yield_now().await;
            device.claim_pins();
        }
        let current = pointers(device);
        if drivers_need_restart(&running, &current) {
            wiring.set_pointers(current.clone());
            running = current;
        }
        if let Some(bootloader) = device.take_reboot() {
            // Give the reply time to reach the host, or the other half, first.
            reboot_at = Some((Instant::now() + Duration::from_millis(100), bootloader));
        }
    }
}

/// Whether changing the pointers from `before` to `after` needs their
/// drivers set up again. The drivers only use how each pointer is wired and
/// a trackball's sensitivity; the other settings (direction, scrolling) are
/// applied by the keyboard logic, so changing them leaves the drivers
/// running. A restart sets a trackball's sensor up again and recalibrates a
/// trackpad.
fn drivers_need_restart(before: &[Pointer], after: &[Pointer]) -> bool {
    let differs = |(old, new): (&Pointer, &Pointer)| old.wiring != new.wiring || old.cpi != new.cpi;
    before.len() != after.len() || before.iter().zip(after).any(differs)
}
