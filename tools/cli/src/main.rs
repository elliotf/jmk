//! Talks to a JMK keyboard over its configuration channel, through the
//! system's HID support (async-hid, in Rust) on Linux, macOS and Windows.
//! `flash` puts the image on the bootloader's drive: on macOS and Windows as
//! a file, on Linux straight onto the disk, which needs no one to mount it.
//!
//! async-hid's calls are async; the CLI runs each to its end where it is
//! made, with `block_on`. A thread reads what the keyboard sends.

#[cfg(target_os = "linux")]
use std::fs::OpenOptions;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{
    self,
    Receiver,
    RecvTimeoutError,
};
use std::time::{
    Duration,
    Instant,
};
use std::{
    env,
    fs,
    thread,
};

#[cfg(target_os = "linux")]
use async_hid::DeviceId;
use async_hid::{
    AsyncHidRead,
    AsyncHidWrite,
    Device,
    DeviceWriter,
    HidBackend,
};
use futures_lite::future::block_on;
use futures_lite::StreamExt;
use jmk_core::Action;
use jmk_proto::frame::{
    self,
    Assembler,
    REPORT_SIZE,
};
/// The protocol's fixed-capacity vector.
use jmk_proto::Vec as PinVec;
use jmk_proto::{
    DeviceMessage,
    DiodeDirection,
    Event,
    HardwareConfig,
    Info,
    MatrixConfig,
    Pin,
    Request,
    Response,
};

const USAGE: &str = "\
usage: jmk [--device <chip id>] <command>

  devices                       connected keyboards with chip id, chip, firmware, name
  info                          firmware, chip and usable pins
  show                          current hardware configuration and layer 0
  matrix <rows> <cols> <col2row|row2col|both>
                                use a diode matrix, pins as 2,3,4
  direct <pins> [active-high]   one pin per switch
  reserve <pins|none>           pins the firmware must never touch
  keys <layer> <usages>         set actions from position 0, HID usages in hex: 04,05
  probe <pins> [seconds]        report connections between pins (default 10 s)
  watch [seconds]               report key positions as they change (default 10 s)
  log [seconds]                 the firmware's log, kept messages first (until Ctrl-C)
  find-sensors                  I2C devices, such as touchpads, on pins not in use or reserved
  save                          write the configuration to flash
  factory-reset                 erase the saved configuration
  reboot                        restart the firmware
  bootloader                    restart into the UF2 bootloader
  flash <file.uf2>              bootloader, write the image, wait for the keyboard

With more than one keyboard connected, --device says which one, by its chip
id from `jmk devices`.

With no keyboard connected, flash writes to a Pico that waits in its
bootloader (a new board, or BOOTSEL held while plugging in).
";

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (device, args) = match args.as_slice() {
        ["--device", device, rest @ ..] => (Some(*device), rest),
        args => (None, args),
    };
    match run(device, args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(device: Option<&str>, args: &[&str]) -> Result<()> {
    let open = || Keyboard::open(&select(device)?.device);
    match args {
        ["devices"] => {
            devices();
            Ok(())
        }
        ["info"] => {
            let info = open()?.info()?;
            let (major, minor, patch) = info.firmware;
            let pins: Vec<String> = (0..64).filter(|p| info.usable_pins >> p & 1 == 1).map(|p| p.to_string()).collect();
            println!("firmware {major}.{minor}.{patch}, protocol {}, {:?}", info.protocol, info.mcu);
            println!("chip id {}", chip_id(&info));
            println!("up to {} keys on {} layers", info.max_keys, info.max_layers);
            println!("usable pins: {}", pins.join(","));
            Ok(())
        }
        ["show"] => {
            let mut keyboard = open()?;
            let hardware = keyboard.hardware()?;
            println!("{hardware:#?}");
            let Response::LayerCount(layers) = keyboard.request(Request::GetLayerCount)? else { return unexpected() };
            let Response::Actions(actions) = keyboard.request(Request::GetActions { layer: 0, pos: 0 })? else {
                return unexpected();
            };
            println!("{layers} layer(s), layer 0 starts with:");
            for (pos, action) in actions.iter().enumerate().take(hardware.matrix.key_count()) {
                println!("  {pos}: {action:?}");
            }
            Ok(())
        }
        ["matrix", rows, cols, diodes] => {
            let diodes = match *diodes {
                "col2row" => DiodeDirection::Col2Row,
                "row2col" => DiodeDirection::Row2Col,
                "both" => DiodeDirection::Both,
                other => return Err(format!("unknown diode direction {other}")),
            };
            let matrix = MatrixConfig::Matrix { rows: pin_list(rows)?, cols: pin_list(cols)?, diodes };
            open()?.set_matrix(matrix)
        }
        ["direct", pins, rest @ ..] => {
            let active_high = match rest {
                [] => false,
                ["active-high"] => true,
                _ => return Err(USAGE.into()),
            };
            open()?.set_matrix(MatrixConfig::Direct { pins: pin_list(pins)?, active_high })
        }
        ["reserve", pins] => {
            let mut keyboard = open()?;
            let mut hardware = keyboard.hardware()?;
            hardware.reserved_pins = if *pins == "none" { Default::default() } else { pin_list(pins)? };
            keyboard.ok(Request::SetHardware(hardware))
        }
        ["keys", layer, usages] => {
            let layer = layer.parse().map_err(|_| format!("bad layer {layer}"))?;
            let usages: Vec<u8> = usages
                .split(',')
                .map(|u| u8::from_str_radix(u, 16).map_err(|_| format!("bad usage {u}")))
                .collect::<Result<_>>()?;
            let mut keyboard = open()?;
            for (chunk, usages) in usages.chunks(jmk_proto::ACTIONS_PER_CHUNK).enumerate() {
                let pos = (chunk * jmk_proto::ACTIONS_PER_CHUNK) as u16;
                let actions = usages.iter().map(|u| Action::key(*u)).collect();
                keyboard.ok(Request::SetActions { layer, pos, actions })?;
            }
            Ok(())
        }
        ["probe", pins, rest @ ..] => {
            let mut keyboard = open()?;
            keyboard.ok(Request::StartProbe(pin_list(pins)?))?;
            keyboard.print_events(seconds(rest)?);
            keyboard.ok(Request::StopProbe)
        }
        ["watch", rest @ ..] => {
            let mut keyboard = open()?;
            keyboard.ok(Request::WatchKeys(true))?;
            keyboard.print_events(seconds(rest)?);
            keyboard.ok(Request::WatchKeys(false))
        }
        ["log", rest @ ..] => {
            let duration = match rest {
                [] => None,
                _ => Some(seconds(rest)?),
            };
            let mut keyboard = open()?;
            keyboard.ok(Request::WatchLog(true))?;
            keyboard.print_log(duration);
            keyboard.ok(Request::WatchLog(false))
        }
        ["find-sensors"] => {
            let found = match open()?.request(Request::FindSensors)? {
                Response::Sensors(found) => found,
                Response::Error(error) => return Err(format!("the keyboard refused: {error:?}")),
                _ => return unexpected(),
            };
            if found.is_empty() {
                println!("no device answered");
            }
            for sensor in found {
                let name = known_device(sensor.address).unwrap_or("unknown");
                println!("SDA {:>2}, SCL {:>2}: 0x{:02x}  {name}", sensor.sda, sensor.scl, sensor.address);
            }
            Ok(())
        }
        ["save"] => open()?.ok(Request::Save),
        ["factory-reset"] => open()?.ok(Request::FactoryReset),
        ["reboot"] => open()?.ok(Request::Reboot { bootloader: false }),
        ["bootloader"] => open()?.ok(Request::Reboot { bootloader: true }),
        ["flash", image] => flash(device, image),
        _ => Err(USAGE.into()),
    }
}

/// I2C devices by their address: the touchpads JMK drives or is meant to,
/// and other parts often found on keyboards.
fn known_device(address: u8) -> Option<&'static str> {
    match address {
        0x2A => Some("Cirque Pinnacle trackpad"),
        0x3C | 0x3D => Some("OLED display (SSD1306 / SH1106), not supported yet"),
        0x74 => Some("Azoteq IQS5xx trackpad (TPS43, TPS65), not supported yet"),
        _ => None,
    }
}

fn unexpected<T>() -> Result<T> {
    Err("unexpected reply from the keyboard".into())
}

fn pin_list<const N: usize>(text: &str) -> Result<PinVec<Pin, N>> {
    let mut pins = PinVec::new();
    for part in text.split(',') {
        let pin = part.parse().map_err(|_| format!("bad pin {part}"))?;
        pins.push(pin).map_err(|_| format!("more than {N} pins"))?;
    }
    Ok(pins)
}

fn seconds(rest: &[&str]) -> Result<Duration> {
    match rest {
        [] => Ok(Duration::from_secs(10)),
        [text] => text.parse().map(Duration::from_secs_f32).map_err(|_| format!("bad duration {text}")),
        _ => Err(USAGE.into()),
    }
}

struct Keyboard {
    writer: DeviceWriter,
    messages: Receiver<DeviceMessage>,
}

impl Keyboard {
    /// Open a configuration channel that [`keyboards`] found. Its reading
    /// half goes to a thread that waits for whatever the keyboard sends.
    fn open(device: &Device) -> Result<Self> {
        let (mut reader, writer) = block_on(device.open()).map_err(|e| format!("{}: {e}", device.name))?;
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            let mut assembler = Assembler::new();
            let mut report = [0u8; REPORT_SIZE];
            while let Ok(len) = block_on(reader.read_input_report(&mut report)) {
                if let Some(Ok(message)) = assembler.push::<DeviceMessage>(&report[..len]) {
                    if sender.send(message).is_err() {
                        break;
                    }
                }
            }
        });
        Ok(Self { writer, messages })
    }

    fn request(&mut self, request: Request) -> Result<Response> {
        let mut failed = None;
        frame::encode(&request, |report| {
            // The report number goes first; this interface has none.
            let mut packet = [0u8; REPORT_SIZE + 1];
            packet[1..].copy_from_slice(report);
            failed = failed.take().or(block_on(self.writer.write_output_report(&packet)).err());
        })
        .map_err(|e| e.to_string())?;
        if let Some(error) = failed {
            return Err(format!("write failed: {error}"));
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.messages.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(DeviceMessage::Response(response)) => return Ok(response),
                Ok(DeviceMessage::Event(event)) => print_event(&event),
                Err(RecvTimeoutError::Timeout) => return Err("the keyboard did not answer".into()),
                Err(RecvTimeoutError::Disconnected) => return Err("the keyboard disconnected".into()),
            }
        }
    }

    fn info(&mut self) -> Result<Info> {
        match self.request(Request::GetInfo)? {
            Response::Info(info) => Ok(info),
            _ => unexpected(),
        }
    }

    fn ok(&mut self, request: Request) -> Result<()> {
        match self.request(request)? {
            Response::Ok => Ok(()),
            Response::Error(error) => Err(format!("the keyboard refused: {error:?}")),
            _ => unexpected(),
        }
    }

    /// The name given to the keyboard in the app, if it has one. Firmware
    /// that answers something else gets no name rather than an error: only
    /// `GetInfo` keeps its place in the protocol for ever.
    fn name(&mut self) -> Option<String> {
        match self.request(Request::GetMeta) {
            Ok(Response::Meta(meta)) if !meta.name.is_empty() => Some(meta.name.to_string()),
            _ => None,
        }
    }

    fn hardware(&mut self) -> Result<HardwareConfig> {
        match self.request(Request::GetHardware)? {
            Response::Hardware(hardware) => Ok(hardware),
            _ => unexpected(),
        }
    }

    fn set_matrix(&mut self, matrix: MatrixConfig) -> Result<()> {
        let hardware = HardwareConfig { matrix, ..self.hardware()? };
        self.ok(Request::SetHardware(hardware))
    }

    fn print_events(&mut self, duration: Duration) {
        let deadline = Instant::now() + duration;
        while let Ok(message) = self.messages.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if let DeviceMessage::Event(event) = message {
                print_event(&event);
            }
        }
    }

    /// Print log messages for this long, or until the program is stopped.
    fn print_log(&mut self, duration: Option<Duration>) {
        let deadline = duration.map(|d| Instant::now() + d);
        let mut next = None;
        loop {
            let wait = deadline.map_or(Duration::from_secs(3600), |d| d.saturating_duration_since(Instant::now()));
            let message = match self.messages.recv_timeout(wait) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) if deadline.is_none() => continue,
                Err(_) => return,
            };
            let DeviceMessage::Event(Event::Log { seq, level, text }) = message else { continue };
            if let Some(expected) = next {
                if seq > expected {
                    println!("({} messages lost)", seq - expected);
                }
            } else if seq > 0 {
                println!("({seq} older messages no longer kept)");
            }
            next = Some(seq + 1);
            println!("{seq:>5} {:<5} {text}", format!("{level:?}").to_lowercase());
        }
    }
}

fn print_event(event: &Event) {
    match event {
        Event::Log { level, text, .. } => println!("log {level:?}: {text}"),
        Event::Key { pos, pressed } => println!("key {pos} {}", if *pressed { "down" } else { "up" }),
        Event::Probe(contacts) => println!("contacts: {contacts:?}"),
        Event::Resolved { pos, layer } => println!("key {pos} used layer {layer}"),
        Event::Layers(layers) => println!("active layers: {layers:#b}"),
        Event::Peer(bytes) => println!("message from the other half, {} bytes", bytes.len()),
        Event::Scroll { x, y } => println!("scroll {x},{y}"),
    }
}

fn chip_id(info: &Info) -> String {
    info.uid.iter().map(|b| format!("{b:02x}")).collect()
}

/// The vendor usage page of the configuration channel (`usb.rs` in
/// jmk-embassy); the app's WebHID filter asks for the same.
const VENDOR_PAGE: u16 = 0xFF4A;

/// A keyboard's configuration channel.
struct Found {
    /// The channel as the system lists it, to open it by.
    device: Device,
    /// The chip id, which newer firmware gives as its USB serial number;
    /// none from older firmware.
    serial: Option<String>,
    /// The USB port it is plugged into, such as `1-5.2`: unlike `path`, it
    /// stays the same when the keyboard restarts. Linux only.
    #[cfg(target_os = "linux")]
    port: Option<String>,
}

/// Every connected keyboard, by its configuration channel: the HID
/// interface with our vendor usage page.
fn keyboards() -> Vec<Found> {
    let listed = block_on(async {
        let backend = HidBackend::default();
        let devices = backend.enumerate().await?;
        Ok::<_, async_hid::HidError>(
            devices.filter(|device| device.usage_page == VENDOR_PAGE).collect::<Vec<_>>().await,
        )
    });
    let Ok(listed) = listed else { return Vec::new() };
    let mut found: Vec<Found> = listed
        .into_iter()
        .map(|device| Found {
            serial: device.serial_number.clone().filter(|serial| !serial.is_empty()),
            #[cfg(target_os = "linux")]
            port: linux_port(&device.id),
            device,
        })
        .collect();
    // In the order they are plugged in where the port is known, else by
    // chip id, so the list stays put from one run to the next.
    #[cfg(target_os = "linux")]
    found.sort_by(|a, b| (&a.port, &a.serial).cmp(&(&b.port, &b.serial)));
    #[cfg(not(target_os = "linux"))]
    found.sort_by(|a, b| a.serial.cmp(&b.serial));
    found.dedup_by(|a, b| a.device.id == b.device.id);
    found
}

/// The keyboard whose chip id `device` names; without one, the only
/// keyboard connected.
fn select(device: Option<&str>) -> Result<Found> {
    let mut found = keyboards();
    match device {
        // The serial number says it without asking; older firmware has to
        // be asked.
        Some(id) => found
            .into_iter()
            .find(|keyboard| match &keyboard.serial {
                Some(serial) => serial == id,
                None => {
                    Keyboard::open(&keyboard.device).and_then(|mut k| k.info()).is_ok_and(|info| chip_id(&info) == id)
                }
            })
            .ok_or_else(|| format!("no keyboard with chip id {id} (see `jmk devices`)")),
        None if found.len() == 1 => Ok(found.remove(0)),
        None if found.is_empty() => Err(NOT_FOUND.into()),
        None => Err("more than one keyboard is connected; choose one with --device (see `jmk devices`)".into()),
    }
}

#[cfg(target_os = "linux")]
const NOT_FOUND: &str = "no JMK keyboard found (or no permission for it: see app/linux/70-jmk-keyboard.rules)";
#[cfg(not(target_os = "linux"))]
const NOT_FOUND: &str = "no JMK keyboard found";

fn devices() {
    for keyboard in keyboards() {
        let found = Keyboard::open(&keyboard.device).and_then(|mut k| Ok((k.info()?, k.name())));
        match found {
            Ok((info, name)) => {
                let (major, minor, patch) = info.firmware;
                // Save the user supplied name for last, because it's the least consistent width
                let name = name.map(|name| format!(", {name:?}")).unwrap_or_default();
                println!("{}  {:?}, firmware {major}.{minor}.{patch}{name}", chip_id(&info), info.mcu);
            }
            Err(error) => println!("{}: {error}", keyboard.device.name),
        }
    }
}

/// The USB port of a hidraw device, such as `/dev/hidraw58`, from sysfs.
#[cfg(target_os = "linux")]
fn linux_port(id: &DeviceId) -> Option<String> {
    let DeviceId::DevPath(path) = id else { return None };
    let name = path.file_name()?;
    usb_port(&fs::canonicalize(Path::new("/sys/class/hidraw").join(name)).ok()?)
}

/// The USB port in a device's sysfs path: the name of the USB device that
/// the interface it hangs off belongs to, such as `1-5.2` in
/// `.../usb1/1-5/1-5.2/1-5.2:1.2/...`.
#[cfg(target_os = "linux")]
fn usb_port(sys: &Path) -> Option<String> {
    let parts: Vec<&str> = sys.iter().filter_map(|part| part.to_str()).collect();
    let bus = parts.iter().position(|part| part.starts_with("usb"))?;
    let interface = parts[bus + 1..].iter().find(|part| part.contains(':'))?;
    interface.split(':').next().map(str::to_string)
}

/// USB disks with their port. Where a disk has partitions, its first one,
/// which is where a bootloader keeps its filesystem.
#[cfg(target_os = "linux")]
fn usb_disks() -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir("/sys/block") else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| {
            let sys = fs::canonicalize(entry.path()).ok()?;
            let port = usb_port(&sys)?;
            let mut partitions: Vec<_> = fs::read_dir(&sys)
                .ok()?
                .flatten()
                .filter(|part| part.path().join("partition").exists())
                .map(|part| part.file_name())
                .collect();
            partitions.sort();
            let name = partitions.into_iter().next().unwrap_or(entry.file_name());
            Some((port, PathBuf::from("/dev").join(name)))
        })
        .collect()
}

/// The port of a board that waits in its bootloader with no firmware to
/// ask: a new one, or one whose BOOTSEL was held. Only when there is
/// exactly one such drive, so the image cannot go to the wrong board.
#[cfg(target_os = "linux")]
fn waiting_bootloader() -> Option<String> {
    // What the boot ROMs of the RP2040 and the RP2350 call their drive.
    const DRIVES: [&str; 2] = ["/dev/disk/by-label/RPI-RP2", "/dev/disk/by-label/RP2350"];
    let mut waiting = DRIVES.iter().filter_map(|drive| fs::canonicalize(drive).ok());
    let drive = waiting.next()?;
    if waiting.next().is_some() {
        return None;
    }
    usb_disks().into_iter().find(|(_, disk)| *disk == drive).map(|(port, _)| port)
}

/// The contents of a .uf2 file, checked to be one.
fn read_image(image: &str) -> Result<Vec<u8>> {
    let image = fs::read(image).map_err(|e| format!("{image}: {e}"))?;
    if image.len() % 512 != 0 || !image.starts_with(b"UF2\n") {
        return Err("not a UF2 file".into());
    }
    Ok(image)
}

/// What every UF2 bootloader puts on its drive, naming the board.
#[cfg(any(test, not(target_os = "linux")))]
const UF2_INFO: &str = "INFO_UF2.TXT";

/// The UF2 bootloader drives among these folders: those with [`UF2_INFO`].
#[cfg(any(test, not(target_os = "linux")))]
fn uf2_drives_in(roots: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut drives: Vec<PathBuf> = roots.into_iter().filter(|root| root.join(UF2_INFO).is_file()).collect();
    drives.sort();
    drives
}

/// The UF2 bootloader drives the system has mounted.
#[cfg(target_os = "macos")]
fn uf2_drives() -> Vec<PathBuf> {
    uf2_drives_in(fs::read_dir("/Volumes").into_iter().flatten().flatten().map(|entry| entry.path()))
}

/// The UF2 bootloader drives the system has mounted. A, B and C are not
/// the drive letters of a new USB drive.
#[cfg(windows)]
fn uf2_drives() -> Vec<PathBuf> {
    uf2_drives_in((b'D'..=b'Z').map(|letter| PathBuf::from(format!("{}:\\", letter as char))))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn uf2_drives() -> Vec<PathBuf> {
    Vec::new()
}

/// The one drive in `now` that is not in `before`, once one appears. Two
/// at once could be anyone's: the image must not go to the wrong board.
#[cfg(any(test, not(target_os = "linux")))]
fn new_drive(before: &[PathBuf], now: Vec<PathBuf>) -> Result<Option<PathBuf>> {
    let mut new = now.into_iter().filter(|drive| !before.contains(drive));
    match (new.next(), new.next()) {
        (None, _) => Ok(None),
        (Some(drive), None) => Ok(Some(drive)),
        _ => Err("more than one bootloader drive appeared; flash one board at a time".into()),
    }
}

/// Put the image on the bootloader's drive as a file. The drive is the one
/// that appears after the keyboard restarts into its bootloader.
#[cfg(not(target_os = "linux"))]
fn flash(device: Option<&str>, image: &str) -> Result<()> {
    let image = read_image(image)?;
    let before = uf2_drives();
    // The chip id of the board being flashed, to know it when it is back.
    let (drive, id) = match before.as_slice() {
        // A board that waits in its bootloader with no firmware to ask: a
        // new one, or one whose BOOTSEL was held. Only when it is the one.
        [drive] if device.is_none() && keyboards().is_empty() => (drive.clone(), None),
        _ => {
            let keyboard = select(device)?;
            let mut opened = Keyboard::open(&keyboard.device)?;
            let id = chip_id(&opened.info()?);
            opened.ok(Request::Reboot { bootloader: true })?;
            drop(opened);
            let drive = wait_for("the bootloader drive", || new_drive(&before, uf2_drives()).transpose())??;
            (drive, Some(id))
        }
    };
    println!("copying to {}", drive.display());
    // The board restarts as soon as the last block arrives, and its drive
    // goes with it: an error then is no failure.
    if let Err(error) = fs::write(drive.join("jmk.uf2"), &image) {
        if drive.join(UF2_INFO).is_file() {
            return Err(format!("write failed: {error}"));
        }
    }
    wait_for("the keyboard", || {
        let keyboard = keyboards()
            .into_iter()
            .find(|keyboard| id.as_ref().is_none_or(|id| keyboard.serial.as_ref() == Some(id)))?;
        Keyboard::open(&keyboard.device).ok()
    })?;
    println!("flashed");
    Ok(())
}

/// Write the image straight onto the bootloader's disk, which is found by
/// the USB port the keyboard was on.
#[cfg(target_os = "linux")]
fn flash(device: Option<&str>, image: &str) -> Result<()> {
    let image = read_image(image)?;
    let port = match waiting_bootloader() {
        Some(port) if device.is_none() && keyboards().is_empty() => port,
        _ => {
            let keyboard = select(device)?;
            let port = keyboard.port.ok_or("cannot tell which USB port the keyboard is on")?;
            Keyboard::open(&keyboard.device)?.ok(Request::Reboot { bootloader: true })?;
            port
        }
    };
    // The bootloader's disk appears on the port the keyboard was on, so no
    // other disk can be taken for it.
    let (disk, file) = wait_for("the bootloader drive", || {
        let (_, disk) = usb_disks().into_iter().find(|(at, _)| *at == port)?;
        let file = OpenOptions::new().write(true).open(&disk).ok()?;
        Some((disk, file))
    })?;
    println!("writing to {}", disk.display());
    // A UF2 bootloader takes UF2 blocks written to any sector of its
    // drive, so no filesystem access is needed. Stay clear of the first
    // sectors, which hold its FAT structures.
    use std::os::unix::fs::FileExt;
    file.write_all_at(&image, 1000 * 512).map_err(|e| format!("write failed: {e}"))?;
    // The board resets as soon as the last block arrives, which can fail the sync.
    let _ = file.sync_all();
    drop(file);
    wait_for("the keyboard", || {
        let keyboard = keyboards().into_iter().find(|keyboard| keyboard.port.as_ref() == Some(&port))?;
        Keyboard::open(&keyboard.device).ok()
    })?;
    println!("flashed");
    Ok(())
}

fn wait_for<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(found) = attempt() {
            return Ok(found);
        }
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {what}"));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for one test, empty.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jmk-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_uf2_drive_is_a_folder_with_its_info_file() {
        let root = scratch("drives");
        for (name, info) in [("RPI-RP2", true), ("USB-STICK", false), ("RP2350", true)] {
            let drive = root.join(name);
            fs::create_dir(&drive).unwrap();
            if info {
                fs::write(drive.join(UF2_INFO), "Board-ID: RPI-RP2\n").unwrap();
            }
        }
        let found = uf2_drives_in(fs::read_dir(&root).unwrap().flatten().map(|entry| entry.path()));
        assert_eq!(found, [root.join("RP2350"), root.join("RPI-RP2")]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_drive_to_flash_is_the_one_that_appeared() {
        let (old, new, other) = (PathBuf::from("E:\\"), PathBuf::from("F:\\"), PathBuf::from("G:\\"));
        let before = [old.clone()];
        assert_eq!(new_drive(&before, vec![old.clone()]), Ok(None));
        assert_eq!(new_drive(&before, vec![old.clone(), new.clone()]), Ok(Some(new.clone())));
        // Two new ones could be anyone's.
        assert!(new_drive(&before, vec![old, new, other]).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_port_is_the_usb_device_of_the_interface() {
        let hidraw = "/sys/devices/pci0000:00/0000:00:02.1/0000:10:00.0/usb1/1-5/1-5.2/1-5.2:1.2/0003:1209:0001.036B/hidraw/hidraw58";
        assert_eq!(usb_port(Path::new(hidraw)).as_deref(), Some("1-5.2"));
        let disk = "/sys/devices/pci0000:00/0000:00:14.0/usb3/3-2/3-2:1.0/host0/target0:0:0/0:0:0:0/block/sda";
        assert_eq!(usb_port(Path::new(disk)).as_deref(), Some("3-2"));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_device_not_on_usb_has_no_port() {
        assert_eq!(usb_port(Path::new("/sys/devices/pci0000:00/0000:00:01.2/0000:01:00.0/nvme/nvme0/nvme0n1")), None);
    }
}
