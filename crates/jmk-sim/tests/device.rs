//! The device logic against simulated wiring, flash and split cable.

use jmk_core::{
    keycode as kc,
    Action,
    Basic,
    Direction,
    MacroStep,
    PointingKey,
};
use jmk_proto::{
    Battery,
    ColorOrder,
    Contact,
    DiodeDirection,
    Effect,
    EncoderConfig,
    Error,
    Event,
    HardwareConfig,
    Indicator,
    Indicators,
    KeyGeometry,
    KeyPart,
    Led,
    LightZone,
    LightingConfig,
    LightingPattern,
    LightingPatternStep,
    LightingPatternZone,
    LinkConfig,
    MatrixConfig,
    Meta,
    Pin,
    Pointer,
    PointerWiring,
    PointingConfig,
    PowerConfig,
    Request,
    Response,
    ScanConfig,
    SensorWiring,
    Shows,
    SplitConfig,
    SplitStatus,
    SplitSync,
};
use jmk_sim::{
    HostEvent,
    VirtualKeyboard,
    Wire,
    Wiring,
};

/// Polls that are certain to contain one complete probe pass in these tests.
const PASS: u64 = 40;

struct Rig {
    kb: VirtualKeyboard,
}

impl Rig {
    fn new(wiring: Wiring) -> Self {
        Rig { kb: VirtualKeyboard::new(wiring, [1; 8]) }
    }

    fn wires(wires: &[Wire]) -> Self {
        Self::new(Wiring { switches: wires.to_vec(), encoders: vec![] })
    }

    fn ok(&mut self, request: Request) {
        assert_eq!(self.kb.request(request), Response::Ok);
    }

    fn refused(&mut self, request: Request, error: Error) {
        assert_eq!(self.kb.request(request), Response::Error(error));
    }

    fn run(&mut self, ms: u64) {
        self.kb.advance(ms);
    }

    /// Keyboard reports since the last call, as "mods:keys".
    fn out(&mut self) -> Vec<String> {
        self.kb.take_host_events().iter().map(show).collect()
    }

    fn events(&mut self) -> Vec<Event> {
        let mut assembler = jmk_proto::frame::Assembler::new();
        let mut events = vec![];
        for report in self.kb.take_reports() {
            if let Some(Ok(jmk_proto::DeviceMessage::Event(event))) = assembler.push(&report) {
                events.push(event);
            }
        }
        events
    }

    fn set_keys(&mut self, layer: u8, keys: &[u8]) {
        let actions = keys.iter().map(|k| Action::key(*k)).collect();
        self.ok(Request::SetActions { layer, pos: 0, actions });
    }

    fn first_actions(&mut self, layer: u8) -> Vec<Action> {
        match self.kb.request(Request::GetActions { layer, pos: 0 }) {
            Response::Actions(actions) => actions.to_vec(),
            other => panic!("expected actions, got {other:?}"),
        }
    }
}

fn show(event: &HostEvent) -> String {
    match event {
        HostEvent::Keyboard { mods, keys } => {
            let keys: Vec<String> = keys.iter().map(|k| format!("{k:02x}")).collect();
            format!("{mods:02x}:{}", keys.join(","))
        }
        HostEvent::Consumer(usage) => format!("consumer {usage:x}"),
        HostEvent::Mouse { buttons, x, y, wheel, pan } => format!("mouse {buttons} {x},{y} {wheel},{pan}"),
    }
}

fn pins<const N: usize>(list: &[Pin]) -> jmk_proto::Vec<Pin, N> {
    list.iter().copied().collect()
}

fn direct(list: &[Pin]) -> HardwareConfig {
    hardware(MatrixConfig::Direct { pins: pins(list), active_high: false })
}

fn hardware(matrix: MatrixConfig) -> HardwareConfig {
    HardwareConfig { matrix, debounce_ms: 5, ..Default::default() }
}

fn matrix_2x2(diodes: DiodeDirection) -> HardwareConfig {
    hardware(MatrixConfig::Matrix { rows: pins(&[2, 3]), cols: pins(&[4, 5]), diodes })
}

/// 2x2 matrix, rows on 2 and 3, columns on 4 and 5, diodes column to row.
fn wired_2x2() -> Wiring {
    Wiring::matrix(&[2, 3], &[4, 5], true)
}

#[test]
fn unconfigured_device_touches_no_pins() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.kb.set_key(0, true);
    rig.run(20);
    assert!(rig.kb.pins().touched().is_empty());
    assert!(rig.out().is_empty());
}

#[test]
fn direct_wiring_types_keys() {
    let mut rig = Rig::new(Wiring::direct(&[7, 9]));
    rig.ok(Request::SetHardware(direct(&[7, 9])));
    rig.set_keys(0, &[kc::A, kc::B]);
    rig.kb.set_key(1, true);
    rig.run(2);
    rig.kb.set_key(1, false);
    rig.run(10);
    assert_eq!(rig.out(), ["00:05", "00:"]);
    assert_eq!(rig.kb.pins().touched(), [7, 9]);
}

#[test]
fn mouse_keys_click_and_move_the_cursor() {
    let mut rig = Rig::new(Wiring::direct(&[7, 9]));
    rig.ok(Request::SetHardware(direct(&[7, 9])));
    let actions = [Action::Basic(Basic::MouseButtons(1)), Action::Basic(Basic::MouseMove(Direction::Right))]
        .into_iter()
        .collect();
    rig.ok(Request::SetActions { layer: 0, pos: 0, actions });
    rig.kb.set_key(0, true);
    rig.run(2);
    rig.kb.set_key(0, false);
    rig.run(10);
    assert_eq!(rig.out(), ["mouse 1 0,0 0,0", "mouse 0 0,0 0,0"]);
    rig.kb.set_key(1, true);
    rig.run(25);
    rig.kb.set_key(1, false);
    rig.run(10);
    let moves = rig.out();
    assert_eq!(moves.len(), 3, "{moves:?}");
    assert!(moves.iter().all(|m| m.starts_with("mouse 0 2,0")), "{moves:?}");
}

#[test]
fn active_high_direct_wiring() {
    let mut rig = Rig::wires(&[Wire::Supply(7)]);
    rig.ok(Request::SetHardware(hardware(MatrixConfig::Direct { pins: pins(&[7]), active_high: true })));
    rig.set_keys(0, &[kc::A]);
    rig.run(5);
    assert!(rig.out().is_empty());
    rig.kb.set_key(0, true);
    rig.run(2);
    assert_eq!(rig.out(), ["00:04"]);
}

#[test]
fn diode_matrix_scans_in_the_configured_direction() {
    let mut rig = Rig::new(wired_2x2());
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Col2Row)));
    rig.set_keys(0, &[kc::A, kc::B, kc::C, kc::D]);
    // Three keys of a square: with diodes the fourth must not ghost.
    for key in [0, 1, 2] {
        rig.kb.set_key(key, true);
    }
    rig.run(2);
    assert_eq!(rig.out(), ["00:04", "00:04,05", "00:04,05,06"]);

    // Scanning against the diodes sees nothing.
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Row2Col)));
    assert_eq!(rig.out(), ["00:"]);
    rig.run(10);
    assert!(rig.out().is_empty());
}

/// Sensor keys that read closed at rest, like the centre key of a Svalboard
/// finger cluster, type when they open and stay quiet while they rest.
#[test]
fn inverted_keys_type_when_they_open() {
    let mut rig = Rig::new(wired_2x2());
    // Key 1 conducts at rest.
    rig.kb.set_key(1, true);
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Col2Row)));
    rig.set_keys(0, &[kc::A, kc::B, kc::C, kc::D]);
    rig.run(2);
    assert_eq!(rig.out(), ["00:05"], "without being told, it reads as held");

    let scan = ScanConfig { inverted: [1].into_iter().collect(), ..Default::default() };
    rig.ok(Request::SetScan(scan.clone()));
    rig.run(10);
    assert_eq!(rig.out(), ["00:"], "told, it is at rest");
    rig.kb.set_key(1, false);
    rig.run(2);
    rig.kb.set_key(0, true);
    rig.run(2);
    assert_eq!(rig.out(), ["00:05", "00:05,04"]);
    rig.kb.set_key(1, true);
    rig.kb.set_key(0, false);
    rig.run(10);
    assert_eq!(rig.out(), ["00:04", "00:"]);

    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetScan), Response::Scan(scan));
    rig.run(10);
    assert!(rig.out().is_empty(), "still at rest after a restart");
}

/// Rows that switch power to sensor clusters, like the Svalboard's: a
/// pull-up cannot switch a cluster off, so all of them answer on every row
/// until the rows not being read are held high.
#[test]
fn sensor_rows_held_high_keep_their_clusters_apart() {
    // Two clusters powered from rows 8 and 7, sharing columns 12 and 13.
    let wires = [(8, 12), (8, 13), (7, 12), (7, 13)].map(|(power, out)| Wire::Sensor { power, out });
    let mut rig = Rig::wires(&wires);
    rig.ok(Request::SetHardware(hardware(MatrixConfig::Matrix {
        rows: pins(&[8, 7]),
        cols: pins(&[12, 13]),
        diodes: DiodeDirection::Col2Row,
    })));
    rig.set_keys(0, &[kc::A, kc::B, kc::C, kc::D]);
    rig.kb.set_key(0, true);
    rig.run(2);
    assert_eq!(rig.out(), ["00:04", "00:04,06"], "left to the pull-ups, both clusters answer");
    rig.kb.set_key(0, false);
    rig.run(10);
    rig.out();

    rig.ok(Request::SetScan(ScanConfig { drive_idle_high: true, ..Default::default() }));
    rig.kb.set_key(0, true);
    rig.run(2);
    rig.kb.set_key(3, true);
    rig.run(2);
    assert_eq!(rig.out(), ["00:04", "00:04,07"]);
}

#[test]
fn scan_settings_are_checked() {
    let mut rig = Rig::new(wired_2x2());
    let unsorted = ScanConfig { inverted: [3, 1].into_iter().collect(), ..Default::default() };
    rig.refused(Request::SetScan(unsorted), Error::OutOfRange);
    let slow = ScanConfig { settle_us: ScanConfig::MAX_SETTLE_US + 1, ..Default::default() };
    rig.refused(Request::SetScan(slow), Error::OutOfRange);
    assert_eq!(rig.kb.request(Request::GetScan), Response::Scan(ScanConfig::default()));
}

/// Keys powered through their row wait the set time for each line.
#[test]
fn a_longer_settle_time_waits_longer_per_line() {
    let waits = |settle_us: u16| {
        let mut rig = Rig::new(wired_2x2());
        rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Col2Row)));
        rig.ok(Request::SetScan(ScanConfig { settle_us, ..Default::default() }));
        let before = rig.kb.pins().settles();
        rig.run(10);
        rig.kb.pins().settles() - before
    };
    // Two rows: a wait after each pull, then a plain one after the last.
    // 90 us counts as 3 settles.
    assert_eq!(waits(0), 10 * 3);
    assert_eq!(waits(90), 10 * (2 * 3 + 1));
}

#[test]
fn bounce_is_ignored() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.set_keys(0, &[kc::A]);
    for closed in [true, false, true, false, true] {
        rig.kb.set_key(0, closed);
        rig.run(1);
    }
    rig.run(10);
    assert_eq!(rig.out(), ["00:04"]);
}

/// One held key with a 5 ms debounce time.
fn one_key() -> Rig {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.set_keys(0, &[kc::A]);
    rig
}

#[test]
fn a_contact_that_lets_go_for_a_moment_does_not_type_twice() {
    let mut rig = one_key();
    rig.kb.set_key(0, true);
    rig.run(20);
    assert_eq!(rig.out(), ["00:04"]);
    // Open for less than the debounce time, well after the press settled.
    rig.kb.set_key(0, false);
    rig.run(4);
    rig.kb.set_key(0, true);
    rig.run(20);
    assert!(rig.out().is_empty());
}

#[test]
fn a_release_that_bounces_for_longer_than_the_debounce_time_is_one_release() {
    let mut rig = one_key();
    rig.kb.set_key(0, true);
    rig.run(20);
    assert_eq!(rig.out(), ["00:04"]);
    // Letting go: the contact flickers for 12 ms before it stays open.
    for closed in [false, true, false, false, true, false, false, false, true, false, false, true] {
        rig.kb.set_key(0, closed);
        rig.run(1);
    }
    rig.kb.set_key(0, false);
    assert!(rig.out().is_empty());
    rig.run(20);
    assert_eq!(rig.out(), ["00:"]);
}

#[test]
fn a_release_counts_after_the_debounce_time_and_a_press_at_once() {
    let mut rig = one_key();
    rig.kb.set_key(0, true);
    rig.run(1);
    assert_eq!(rig.out(), ["00:04"]);
    rig.run(20);
    rig.kb.set_key(0, false);
    rig.run(5);
    assert!(rig.out().is_empty());
    rig.run(2);
    assert_eq!(rig.out(), ["00:"]);
    rig.kb.set_key(0, true);
    rig.run(1);
    assert_eq!(rig.out(), ["00:04"]);
}

/// A 2x2 duplex matrix (rows 2 and 3, columns 4 and 5): four switches with
/// their diodes from column to row, then four with them from row to column.
fn duplex_wires() -> Vec<Wire> {
    let crossings = [(2, 4), (2, 5), (3, 4), (3, 5)];
    let first = crossings.iter().map(|(row, col)| Wire::Diode { anode: *col, cathode: *row });
    let second = crossings.iter().map(|(row, col)| Wire::Diode { anode: *row, cathode: *col });
    first.chain(second).collect()
}

#[test]
fn a_duplex_matrix_has_two_keys_per_crossing() {
    let mut rig = Rig::wires(&duplex_wires());
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Both)));
    rig.set_keys(0, &[kc::A, kc::B, kc::C, kc::D, kc::E, kc::F, 0x0a, 0x0b]);
    // Both switches of the first crossing, then both of the last.
    for (key, report) in [(0, "00:04"), (4, "00:04,08"), (3, "00:04,08,07"), (7, "00:04,08,07,0b")] {
        rig.kb.set_key(key, true);
        rig.run(3);
        assert_eq!(rig.out(), [report]);
    }
    // Scanned one way only, half of the switches are not seen.
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Col2Row)));
    rig.out();
    rig.run(3);
    assert_eq!(rig.out(), ["00:04", "00:04,07"]);
}

#[test]
fn one_board_mixes_a_matrix_with_keys_on_their_own_pins() {
    let mut wires = duplex_wires();
    wires.extend([Wire::Ground(7), Wire::Ground(8), Wire::Supply(9)]);
    let mut rig = Rig::wires(&wires);
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Both)));
    let to_ground = MatrixConfig::Direct { pins: pins(&[7, 8]), active_high: false };
    let to_supply = MatrixConfig::Direct { pins: pins(&[9]), active_high: true };
    // A pin cannot be in two groups.
    let clash = MatrixConfig::Direct { pins: pins(&[4]), active_high: false };
    rig.refused(Request::SetMoreWiring([clash].into_iter().collect()), Error::DuplicatePin(4));
    rig.ok(Request::SetMoreWiring([to_ground.clone(), to_supply.clone()].into_iter().collect()));
    for layer_pos in 0..11u16 {
        rig.ok(Request::SetActions {
            layer: 0,
            pos: layer_pos,
            actions: [Action::key(kc::A + layer_pos as u8)].into_iter().collect(),
        });
    }
    // The groups take their positions one after the other: 8 in the matrix, 2 to ground, 1 to supply.
    for (key, report) in [(5, "00:09"), (8, "00:09,0c"), (9, "00:09,0c,0d"), (10, "00:09,0c,0d,0e")] {
        rig.kb.set_key(key, true);
        rig.run(3);
        assert_eq!(rig.out(), [report]);
    }
    for key in [5, 8, 9, 10] {
        rig.kb.set_key(key, false);
    }
    rig.run(20);
    rig.out();

    // It is kept through a restart.
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(
        rig.kb.request(Request::GetMoreWiring),
        Response::MoreWiring([to_ground, to_supply].into_iter().collect())
    );
    rig.kb.set_key(10, true);
    rig.run(3);
    assert_eq!(rig.out(), ["00:0e"]);

    // The first group may not take a pin of another either.
    rig.refused(Request::SetHardware(direct(&[9])), Error::DuplicatePin(9));
}

#[test]
fn a_switch_without_a_diode_in_a_duplex_matrix_is_one_key() {
    // The first crossing holds one switch without a diode instead of two with.
    let mut wires = duplex_wires();
    wires[0] = Wire::Plain(2, 4);
    wires.remove(4);
    let mut rig = Rig::wires(&wires);
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Both)));
    rig.set_keys(0, &[kc::A, kc::B, kc::C, kc::D, kc::E, kc::F, 0x0a, 0x0b]);
    // Read in both directions it closes both positions of its crossing.
    rig.kb.set_key(0, true);
    rig.run(3);
    assert_eq!(rig.out(), ["00:04", "00:04,08"]);
    rig.kb.set_key(0, false);
    rig.run(20);
    rig.out();

    rig.refused(Request::SetDoubles([8].into_iter().collect()), Error::OutOfRange);
    rig.ok(Request::SetDoubles([4].into_iter().collect()));
    rig.kb.set_key(0, true);
    rig.run(3);
    assert_eq!(rig.out(), ["00:04"]);
    // The second switch of another crossing still reads.
    rig.kb.set_key(4, true);
    rig.run(3);
    assert_eq!(rig.out(), ["00:04,09"]);
    for key in [0, 4] {
        rig.kb.set_key(key, false);
    }
    rig.run(20);
    rig.out();

    // It is kept through a restart, and goes with the wiring it was counted in.
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetDoubles), Response::Doubles([4].into_iter().collect()));
    rig.kb.set_key(0, true);
    rig.run(3);
    assert_eq!(rig.out(), ["00:04"]);
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Both)));
    assert_eq!(rig.kb.request(Request::GetDoubles), Response::Doubles(Default::default()));
}

#[test]
fn a_board_reads_a_diode_matrix_and_lone_switches_between_pins_of_their_own() {
    // A 2x2 matrix with diodes, and six switches without, each between two pins of its own.
    let lone: Vec<(Pin, Pin)> = (0..6).map(|n| (6 + 2 * n, 7 + 2 * n)).collect();
    let mut wiring = wired_2x2();
    wiring.switches.extend(lone.iter().map(|(a, b)| Wire::Plain(*a, *b)));
    let mut rig = Rig::new(wiring);
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Col2Row)));
    let groups = lone.iter().map(|(a, b)| MatrixConfig::Matrix {
        rows: pins(&[*a]),
        cols: pins(&[*b]),
        diodes: DiodeDirection::Col2Row,
    });
    rig.ok(Request::SetMoreWiring(groups.collect()));
    for pos in 0..10u16 {
        rig.ok(Request::SetActions { layer: 0, pos, actions: [Action::key(kc::A + pos as u8)].into_iter().collect() });
    }
    for (key, report) in [(3, "00:07"), (4, "00:07,08"), (9, "00:07,08,0d")] {
        rig.kb.set_key(key, true);
        rig.run(3);
        assert_eq!(rig.out(), [report]);
    }
}

#[test]
fn watch_keys_reports_positions() {
    let mut rig = Rig::new(wired_2x2());
    rig.ok(Request::SetHardware(matrix_2x2(DiodeDirection::Col2Row)));
    rig.ok(Request::WatchKeys(true));
    rig.kb.set_key(3, true);
    rig.run(2);
    assert_eq!(
        rig.events(),
        [Event::Key { pos: 3, pressed: true }, Event::Resolved { pos: 3, layer: 0 }, Event::Layers(0b01)]
    );
}

#[test]
fn layer_hold_on_a_diode_matrix_reports_the_layer_used() {
    // Three rows of two keys with the diodes from row to column.
    let (rows, cols) = ([18, 19, 20], [16, 17]);
    let mut rig = Rig::new(Wiring::matrix(&rows, &cols, false));
    rig.ok(Request::SetHardware(hardware(MatrixConfig::Matrix {
        rows: rows.into_iter().collect(),
        cols: cols.into_iter().collect(),
        diodes: DiodeDirection::Row2Col,
    })));
    rig.ok(Request::SetLayerCount(2));
    rig.set_keys(0, &[kc::A, kc::B, kc::C, kc::D, kc::E, kc::F]);
    rig.ok(Request::SetActions {
        layer: 0,
        pos: 4,
        actions: [Action::Basic(Basic::MomentaryLayer(1))].into_iter().collect(),
    });
    rig.ok(Request::SetActions { layer: 1, pos: 0, actions: [Action::key(kc::N1)].into_iter().collect() });
    rig.ok(Request::WatchKeys(true));
    rig.run(2);
    assert_eq!(rig.events(), [Event::Layers(0b01)]);

    rig.kb.set_key(4, true);
    rig.run(10);
    assert_eq!(
        rig.events(),
        [Event::Key { pos: 4, pressed: true }, Event::Resolved { pos: 4, layer: 0 }, Event::Layers(0b11)]
    );
    // Same column as the layer key: layer 1 has its own key here.
    rig.kb.set_key(0, true);
    rig.run(10);
    assert_eq!(rig.events(), [Event::Key { pos: 0, pressed: true }, Event::Resolved { pos: 0, layer: 1 }]);
    // Other column: see-through on layer 1, so the base layer's key.
    rig.kb.set_key(1, true);
    rig.run(10);
    assert_eq!(rig.events(), [Event::Key { pos: 1, pressed: true }, Event::Resolved { pos: 1, layer: 0 }]);
    assert_eq!(rig.out(), ["00:1e", "00:1e,05"]);

    for key in [0, 1, 4] {
        rig.kb.set_key(key, false);
    }
    rig.run(10);
    assert_eq!(rig.events().last(), Some(&Event::Layers(0b01)));
    rig.kb.set_key(0, true);
    rig.run(10);
    assert_eq!(rig.out(), ["00:05", "00:", "00:04"]);
}

#[test]
fn probe_finds_matrix_links_and_diode_direction() {
    let mut rig = Rig::new(wired_2x2());
    rig.ok(Request::StartProbe(pins(&[2, 3, 4, 5, 6])));
    rig.run(PASS);
    assert!(rig.events().is_empty(), "nothing pressed yet");

    rig.kb.set_key(1, true); // column 5, row 2
    rig.run(PASS);
    let link = Contact::Link { driven: 2, sensed: 5 };
    assert_eq!(rig.events(), [Event::Probe([link].into_iter().collect())]);

    rig.kb.set_key(1, false);
    rig.run(PASS);
    assert_eq!(rig.events(), [Event::Probe(Default::default())]);
    assert!(rig.out().is_empty(), "probing must not type");
}

#[test]
fn probe_finds_direct_and_diodeless_switches() {
    let mut rig = Rig::wires(&[Wire::Ground(7), Wire::Supply(8), Wire::Plain(10, 11)]);
    rig.ok(Request::StartProbe(pins(&[7, 8, 10, 11])));
    for key in 0..3 {
        rig.kb.set_key(key, true);
    }
    rig.run(PASS);
    let expected = [
        Contact::Supply(8),
        Contact::Ground(7),
        Contact::Link { driven: 10, sensed: 11 },
        Contact::Link { driven: 11, sensed: 10 },
    ];
    assert_eq!(rig.events(), [Event::Probe(expected.into_iter().collect())]);
}

#[test]
fn a_switch_without_a_diode_never_shows_one_way_only() {
    // Whenever in a pass over the pins the switch closes.
    for delay in 0..20 {
        let mut rig = Rig::wires(&[Wire::Plain(10, 14)]);
        rig.ok(Request::StartProbe(pins(&[9, 10, 11, 12, 13, 14, 15])));
        rig.run(PASS + delay);
        rig.kb.set_key(0, true);
        rig.run(PASS);
        let both = [Contact::Link { driven: 10, sensed: 14 }, Contact::Link { driven: 14, sensed: 10 }];
        for event in rig.events() {
            let Event::Probe(contacts) = event else { panic!("unexpected {event:?}") };
            assert_eq!(contacts.len(), 2, "after {delay} ms: {contacts:?}");
            assert!(both.iter().all(|link| contacts.contains(link)));
        }
    }
}

#[test]
fn probe_catches_the_short_pulses_of_a_knob() {
    let mut rig = Rig::new(Wiring { encoders: vec![(10, 11)], ..Wiring::direct(&[7]) });
    rig.ok(Request::StartProbe((0..26).collect()));
    rig.run(PASS);
    for _ in 0..3 {
        rig.kb.turn_encoder(0, true);
    }
    rig.run(PASS);
    let mut grounded: Vec<Pin> = rig
        .events()
        .into_iter()
        .flat_map(|event| match event {
            Event::Probe(contacts) => contacts.to_vec(),
            _ => vec![],
        })
        .filter_map(|contact| match contact {
            Contact::Ground(pin) => Some(pin),
            _ => None,
        })
        .collect();
    grounded.sort();
    grounded.dedup();
    assert_eq!(grounded, [10, 11]);
}

#[test]
fn probing_many_pins_keeps_each_poll_short() {
    // Each poll may wait for levels to settle only a couple of times,
    // however many pins are probed; a long poll starves USB on real hardware.
    let mut rig = Rig::wires(&[]);
    rig.ok(Request::StartProbe((0..30).collect()));
    for _ in 0..100 {
        let before = rig.kb.pins().settles();
        rig.run(1);
        assert!(rig.kb.pins().settles() - before <= 2);
    }
}

#[test]
fn reserved_and_unusable_pins_are_never_touched() {
    let mut rig = Rig::wires(&[]);
    let mut hw = hardware(MatrixConfig::None);
    hw.reserved_pins = pins(&[16, 17]);
    rig.ok(Request::SetHardware(hw.clone()));

    rig.refused(Request::StartProbe(pins(&[2, 3, 17])), Error::ReservedPin(17));
    rig.refused(Request::StartProbe(pins(&[2, 30])), Error::UnusablePin(30));

    hw.matrix = MatrixConfig::Direct { pins: pins(&[4, 16]), active_high: false };
    rig.refused(Request::SetHardware(hw.clone()), Error::ReservedPin(16));
    hw.matrix = MatrixConfig::Direct { pins: pins(&[4, 4]), active_high: false };
    rig.refused(Request::SetHardware(hw.clone()), Error::DuplicatePin(4));
    hw.matrix = MatrixConfig::Direct { pins: pins(&[4]), active_high: false };
    hw.encoders = [EncoderConfig { a: 4, b: 5, steps_per_detent: 4 }].into_iter().collect();
    rig.refused(Request::SetHardware(hw), Error::DuplicatePin(4));

    rig.run(10);
    assert!(rig.kb.pins().touched().is_empty());
}

#[test]
fn stopping_a_probe_resumes_typing() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.set_keys(0, &[kc::A]);
    rig.ok(Request::StartProbe(pins(&[7, 8])));
    rig.kb.set_key(0, true);
    rig.run(5);
    assert!(rig.out().is_empty());
    rig.ok(Request::StopProbe);
    rig.run(2);
    assert_eq!(rig.out(), ["00:04"]);
}

#[test]
fn everything_survives_reboot_after_save_only() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    let hw = direct(&[7]);
    let hold_tap = Action::HoldTap { hold: Basic::MomentaryLayer(1), tap: Basic::Key(kc::SPACE), profile: 1 };
    let meta = Meta { name: "Test pad".try_into().unwrap(), controller: "pico".try_into().unwrap() };
    let shape = KeyGeometry { x: 0, y: 150, w: 100, h: 200, r: -150 };
    let steps = [MacroStep::Tap(kc::A), MacroStep::DelayMs(300)];
    let configure = |rig: &mut Rig| {
        rig.ok(Request::SetHardware(hw.clone()));
        rig.ok(Request::SetLayerCount(2));
        rig.ok(Request::SetActions { layer: 1, pos: 0, actions: [hold_tap].into_iter().collect() });
        rig.ok(Request::SetMeta(meta.clone()));
        rig.ok(Request::SetLayout { start: 0, keys: [shape].into_iter().collect() });
        rig.ok(Request::SetMacro { index: 3, start: 0, steps: steps.into_iter().collect() });
    };

    configure(&mut rig);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetHardware), Response::Hardware(hardware(MatrixConfig::None)));

    configure(&mut rig);
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetHardware), Response::Hardware(hw));
    assert_eq!(rig.kb.request(Request::GetLayerCount), Response::LayerCount(2));
    assert_eq!(rig.first_actions(1)[..2], [hold_tap, Action::Transparent]);
    assert_eq!(rig.kb.request(Request::GetMeta), Response::Meta(meta));
    assert_eq!(
        rig.kb.request(Request::GetLayout { start: 0 }),
        Response::Layout { total: 1, keys: [shape].into_iter().collect() }
    );
    assert_eq!(
        rig.kb.request(Request::GetMacro { index: 3, start: 0 }),
        Response::Macro { total: 2, steps: steps.into_iter().collect() }
    );
}

#[test]
fn power_cut_during_save_keeps_previous_configuration() {
    let mut rig = Rig::wires(&[]);
    rig.set_keys(0, &[kc::A]);
    rig.ok(Request::Save);
    rig.set_keys(0, &[kc::B]);
    rig.ok(Request::Save);

    rig.set_keys(0, &[kc::C]);
    rig.kb.flash().fail_after_writes(Some(0));
    rig.refused(Request::Save, Error::Storage);
    rig.kb.flash().fail_after_writes(None);

    rig.kb.reboot();
    assert_eq!(rig.first_actions(0)[0], Action::key(kc::B));

    // The next save must still work and win.
    rig.set_keys(0, &[kc::D]);
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.first_actions(0)[0], Action::key(kc::D));
}

#[test]
fn factory_reset_erases_everything() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.ok(Request::Save);
    rig.ok(Request::FactoryReset);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetHardware), Response::Hardware(hardware(MatrixConfig::None)));
}

#[test]
fn macros_can_be_edited_independently() {
    let mut rig = Rig::wires(&[]);
    let taps = |keys: &[u8]| keys.iter().map(|k| MacroStep::Tap(*k)).collect::<jmk_proto::Vec<_, 32>>();
    let read = |rig: &mut Rig, index| match rig.kb.request(Request::GetMacro { index, start: 0 }) {
        Response::Macro { steps, .. } => steps,
        other => panic!("expected macro, got {other:?}"),
    };
    rig.ok(Request::SetMacro { index: 0, start: 0, steps: taps(&[1, 2, 3]) });
    rig.ok(Request::SetMacro { index: 2, start: 0, steps: taps(&[7, 8]) });
    rig.ok(Request::SetMacro { index: 1, start: 0, steps: taps(&[4, 5, 6]) });
    // Shrinking and growing one macro leaves its neighbours alone.
    rig.ok(Request::SetMacro { index: 0, start: 0, steps: taps(&[9]) });
    rig.ok(Request::SetMacro { index: 1, start: 3, steps: taps(&[10]) });
    assert_eq!(read(&mut rig, 0), taps(&[9]));
    assert_eq!(read(&mut rig, 1), taps(&[4, 5, 6, 10]));
    assert_eq!(read(&mut rig, 2), taps(&[7, 8]));
    rig.refused(Request::SetMacro { index: 0, start: 5, steps: taps(&[1]) }, Error::OutOfRange);
    rig.refused(Request::SetMacro { index: 16, start: 0, steps: taps(&[1]) }, Error::OutOfRange);

    // The pool is shared and bounded.
    let chunk = taps(&[1; 32]);
    for part in 0..15 {
        rig.ok(Request::SetMacro { index: 5, start: part * 32, steps: chunk.clone() });
    }
    rig.refused(Request::SetMacro { index: 5, start: 480, steps: chunk }, Error::Full);
}

#[test]
fn macro_key_types_text() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.ok(Request::SetActions { layer: 0, pos: 0, actions: [Action::Basic(Basic::Macro(0))].into_iter().collect() });
    let steps = [MacroStep::Tap(kc::A), MacroStep::Tap(kc::B)];
    rig.ok(Request::SetMacro { index: 0, start: 0, steps: steps.into_iter().collect() });
    rig.kb.set_key(0, true);
    rig.run(30);
    assert_eq!(rig.out(), ["00:04", "00:", "00:05", "00:"]);
}

#[test]
fn macro_holds_a_modifier_waits_and_goes_on() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.ok(Request::SetActions { layer: 0, pos: 0, actions: [Action::Basic(Basic::Macro(2))].into_iter().collect() });
    let steps = [
        MacroStep::Press(0xe1),
        MacroStep::DelayMs(30),
        MacroStep::Tap(0x0b),
        MacroStep::Release(0xe1),
        MacroStep::DelayMs(30),
        MacroStep::Tap(0x0c),
    ];
    rig.ok(Request::SetMacro { index: 2, start: 0, steps: steps.into_iter().collect() });
    rig.kb.set_key(0, true);
    rig.run(110);
    rig.kb.set_key(0, false);
    rig.run(100);
    assert_eq!(rig.out(), ["02:", "02:0b", "02:", "00:", "00:0c", "00:"]);
}

#[test]
fn encoder_clicks_tap_their_positions() {
    let mut rig = Rig::new(Wiring { encoders: vec![(10, 11)], ..Wiring::direct(&[7]) });
    let mut hw = direct(&[7]);
    hw.encoders = [EncoderConfig { a: 10, b: 11, steps_per_detent: 4 }].into_iter().collect();
    rig.ok(Request::SetHardware(hw));
    // Position 0 is the key, 1 counter-clockwise, 2 clockwise.
    rig.set_keys(0, &[kc::A, kc::J, kc::K]);
    rig.kb.turn_encoder(0, true);
    rig.kb.turn_encoder(0, true);
    rig.kb.turn_encoder(0, false);
    assert_eq!(rig.out(), ["00:0e", "00:", "00:0e", "00:", "00:0d", "00:"]);
}

/// Two halves of three direct-wired keys each, joined by a cable and both
/// plugged into the computer. Both hold the same keymap.
fn split_pair() -> (Rig, Rig) {
    let link = LinkConfig::Uart { tx: 0, rx: 1 };
    let mut left = Rig::new(Wiring::direct(&[2, 3, 4]));
    let mut right =
        Rig { kb: VirtualKeyboard::new(Wiring { encoders: vec![(10, 11)], ..Wiring::direct(&[2, 3, 4]) }, [2; 8]) };
    VirtualKeyboard::connect(&mut left.kb, &mut right.kb);
    left.ok(Request::SetHardware(HardwareConfig {
        split: SplitConfig::Half { link, offset: 0 },
        ..direct(&[2, 3, 4])
    }));
    right.ok(Request::SetHardware(HardwareConfig {
        split: SplitConfig::Half { link, offset: 3 },
        encoders: [EncoderConfig { a: 10, b: 11, steps_per_detent: 4 }].into_iter().collect(),
        ..direct(&[2, 3, 4])
    }));
    // Left keys are positions 0..3, right keys 3..6, right encoder 6 and 7.
    for half in [&mut left, &mut right] {
        half.set_keys(0, &[kc::A, kc::B, kc::C, kc::D, kc::E, kc::F, kc::J, kc::K]);
    }
    (left, right)
}

#[test]
fn a_cable_with_one_data_wire_is_a_link_of_its_own() {
    let mut rig = Rig::new(Wiring::direct(&[2, 3, 4]));
    let link = LinkConfig::Wire { pin: 5 };
    rig.ok(Request::SetHardware(HardwareConfig { split: SplitConfig::Half { link, offset: 0 }, ..direct(&[2, 3, 4]) }));
    // The wire's pin is taken like any other: no key can be on it.
    let clash = HardwareConfig { split: SplitConfig::Half { link, offset: 0 }, ..direct(&[2, 3, 5]) };
    assert!(matches!(rig.kb.request(Request::SetHardware(clash)), Response::Error(_)));
}

fn run_both(left: &mut Rig, right: &mut Rig, ms: u64) {
    for _ in 0..ms {
        right.run(1);
        left.run(1);
    }
}

fn split_status(rig: &mut Rig) -> SplitStatus {
    match rig.kb.request(Request::GetSplitStatus) {
        Response::SplitStatus(status) => status,
        other => panic!("unexpected reply {other:?}"),
    }
}

#[test]
fn with_both_halves_on_usb_only_the_first_one_types() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 600);
    let status = split_status(&mut left);
    assert_eq!(
        (status.connected, status.remote_positions, status.leading, status.sync, status.peer_uid),
        (true, 5, true, SplitSync::Same, [2; 8])
    );
    let status = split_status(&mut right);
    assert_eq!((status.connected, status.remote_positions, status.leading, status.peer_uid), (true, 3, false, [1; 8]));

    left.kb.set_key(0, true);
    right.kb.set_key(2, true);
    run_both(&mut left, &mut right, 5);
    right.kb.set_key(2, false);
    run_both(&mut left, &mut right, 10);
    assert_eq!(left.out(), ["00:04", "00:04,09", "00:04"]);
    assert!(right.out().is_empty(), "nothing is typed twice");

    right.kb.turn_encoder(0, true);
    run_both(&mut left, &mut right, 5);
    assert_eq!(left.out(), ["00:04,0e", "00:04"]);
    assert!(right.out().is_empty());
}

#[test]
fn a_half_whose_setup_was_just_changed_does_not_type_a_key_twice() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 600);
    // Setting the right half up again makes it start afresh. A key pressed
    // on it straight away is typed by the left half only, as before.
    let link = LinkConfig::Uart { tx: 0, rx: 1 };
    right.ok(Request::SetHardware(HardwareConfig {
        split: SplitConfig::Half { link, offset: 3 },
        encoders: [EncoderConfig { a: 10, b: 11, steps_per_detent: 4 }].into_iter().collect(),
        ..direct(&[2, 3, 4])
    }));
    left.out();
    right.out();
    right.kb.set_key(0, true);
    run_both(&mut left, &mut right, 400);
    assert_eq!(left.out(), ["00:07"]);
    assert!(right.out().is_empty(), "nothing is typed twice");
}

#[test]
fn whichever_half_has_the_computer_types_for_both() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 10);
    left.kb.set_key(0, true);
    run_both(&mut left, &mut right, 10);
    assert_eq!(left.out(), ["00:04"]);

    // Only the right half's USB cable stays in: it takes over, and the key
    // still held on the left half arrives through it.
    left.kb.set_usb(false);
    run_both(&mut left, &mut right, 120);
    assert!(split_status(&mut right).leading);
    assert!(!split_status(&mut left).leading);
    assert_eq!(right.out(), ["00:04"]);
    right.kb.set_key(1, true);
    run_both(&mut left, &mut right, 10);
    assert_eq!(right.out(), ["00:04,08"]);
    right.kb.turn_encoder(0, true);
    run_both(&mut left, &mut right, 5);
    assert_eq!(right.out(), ["00:04,08,0e", "00:04,08"]);
    assert!(left.out().is_empty());

    // Back on both cables the first half types again and the other lets go.
    left.kb.set_usb(true);
    run_both(&mut left, &mut right, 120);
    assert_eq!(right.out(), ["00:"]);
    assert_eq!(left.out(), ["00:08"]);
}

#[test]
fn while_the_computer_sleeps_the_half_plugged_into_it_types_so_either_half_can_wake_it() {
    let (mut left, mut right) = split_pair();
    // Only the right half is plugged into the computer.
    left.kb.set_usb(false);
    run_both(&mut left, &mut right, 120);
    assert!(split_status(&mut right).leading);

    // The computer sleeps. The first half has no computer at all, so the
    // right half keeps typing, and a key on the left half reaches the
    // computer through it: on a real bus that report wakes the computer.
    right.kb.set_computer_asleep(true);
    run_both(&mut left, &mut right, 120);
    assert!(split_status(&mut right).leading, "the half with the sleeping computer types");
    assert!(!split_status(&mut left).leading);
    left.kb.set_key(0, true);
    run_both(&mut left, &mut right, 10);
    assert_eq!(right.out(), ["00:04"]);

    // Awake again, nothing changes: it still types.
    right.kb.set_computer_asleep(false);
    run_both(&mut left, &mut right, 120);
    assert!(split_status(&mut right).leading);
}

#[test]
fn without_the_cable_each_half_types_its_own_keys() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 10);
    right.kb.set_key(0, true);
    run_both(&mut left, &mut right, 10);
    assert_eq!(left.out(), ["00:07"]);
    assert!(right.out().is_empty());

    left.kb.set_cable(false);
    run_both(&mut left, &mut right, 400);
    assert_eq!(left.out(), ["00:"], "the other half's keys are let go");
    let status = split_status(&mut left);
    assert!(!status.connected && status.leading);
    assert!(split_status(&mut right).leading);
    right.kb.set_key(0, false);
    right.kb.set_key(1, true);
    left.kb.set_key(2, true);
    run_both(&mut left, &mut right, 10);
    assert_eq!(right.out(), ["00:08"]);
    assert_eq!(left.out(), ["00:06"]);
    left.kb.set_key(2, false);
    run_both(&mut left, &mut right, 10);
    left.out();

    // Plugged back in, the key that is still held comes back by itself,
    // now through the first half.
    left.kb.set_cable(true);
    run_both(&mut left, &mut right, 100);
    assert_eq!(left.out(), ["00:08"]);
    assert_eq!(right.out(), ["00:"]);
}

fn saved_pair() -> (Rig, Rig) {
    let (mut left, mut right) = split_pair();
    left.ok(Request::Save);
    right.ok(Request::Save);
    run_both(&mut left, &mut right, 1000);
    assert_eq!(split_status(&mut left).sync, SplitSync::Same);
    assert_eq!(split_status(&mut right).sync, SplitSync::Same);
    (left, right)
}

#[test]
fn a_saved_change_reaches_the_other_half_through_the_cable() {
    let (mut left, mut right) = saved_pair();
    assert_eq!((split_status(&mut left).revision, split_status(&mut right).revision), (1, 1));
    // Three layers and a macro, so it takes a good number of pieces.
    left.ok(Request::SetLayerCount(3));
    left.set_keys(0, &[kc::Z, kc::B, kc::C, kc::D, kc::E, kc::F, kc::J, kc::K]);
    left.set_keys(2, &[kc::N1]);
    left.ok(Request::SetMacro { index: 1, start: 0, steps: [MacroStep::Tap(kc::N0)].into_iter().collect() });
    left.ok(Request::SetLayerColors([0, 3, 5].into_iter().collect()));
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.first_actions(0)[0], Action::key(kc::Z));
    assert_eq!(right.first_actions(2)[0], Action::key(kc::N1));
    assert_eq!(right.kb.request(Request::GetLayerColors), left.kb.request(Request::GetLayerColors));
    assert_eq!(
        right.kb.request(Request::GetMacro { index: 1, start: 0 }),
        left.kb.request(Request::GetMacro { index: 1, start: 0 })
    );
    let (l, r) = (split_status(&mut left), split_status(&mut right));
    assert_eq!((l.sync, r.sync), (SplitSync::Same, SplitSync::Same));
    assert_eq!((l.revision, r.revision, l.digest), (2, 2, r.digest));
    // The other half saved it by itself, and alone it types the new key.
    right.kb.reboot();
    right.kb.set_cable(false);
    run_both(&mut left, &mut right, 400);
    left.kb.set_key(0, true);
    left.run(10);
    assert_eq!(left.out(), ["00:1d"]);
    assert_eq!(right.first_actions(0)[0], Action::key(kc::Z));
}

#[test]
fn second_rectangles_of_keys_are_kept_with_the_layout() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    let key = |x| KeyGeometry { x, y: 0, w: 125, h: 200, r: 0 };
    let layout = |keys: &[KeyGeometry]| Request::SetLayout { start: 0, keys: keys.iter().copied().collect() };
    let iso = KeyPart { key: 1, x: -25, y: 0, w: 150, h: 100 };
    let caps = KeyPart { key: 0, x: 0, y: 0, w: 175, h: 100 };
    let parts = |list: &[KeyPart]| list.iter().copied().collect::<jmk_proto::KeyParts>();
    assert_eq!(rig.kb.request(Request::GetKeyParts), Response::KeyParts(parts(&[])));

    // Only for keys the layout has, in order, each once.
    rig.refused(Request::SetKeyParts(parts(&[iso])), Error::OutOfRange);
    rig.ok(layout(&[key(0), key(125), key(250)]));
    rig.refused(Request::SetKeyParts(parts(&[iso, caps])), Error::OutOfRange);
    rig.refused(Request::SetKeyParts(parts(&[iso, iso])), Error::OutOfRange);
    rig.refused(Request::SetKeyParts(parts(&[KeyPart { key: 3, ..iso }])), Error::OutOfRange);
    rig.ok(Request::SetKeyParts(parts(&[caps, iso])));
    assert_eq!(rig.kb.request(Request::GetKeyParts), Response::KeyParts(parts(&[caps, iso])));

    // Kept through a restart once saved.
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetKeyParts), Response::KeyParts(parts(&[caps, iso])));

    // Replacing keys drops their parts: an older app that knows nothing of
    // them leaves no stray rectangle behind.
    rig.ok(Request::SetLayout { start: 1, keys: [key(125)].into_iter().collect() });
    assert_eq!(rig.kb.request(Request::GetKeyParts), Response::KeyParts(parts(&[caps])));
    rig.ok(layout(&[key(0)]));
    assert_eq!(rig.kb.request(Request::GetKeyParts), Response::KeyParts(parts(&[])));
}

#[test]
fn the_second_rectangles_of_keys_reach_the_other_half() {
    let (mut left, mut right) = saved_pair();
    let digest = split_status(&mut left).digest;
    let keys: jmk_proto::Vec<KeyGeometry, 16> =
        (0..8).map(|i| KeyGeometry { x: i * 100, y: 0, w: 100, h: 100, r: 0 }).collect();
    let iso: jmk_proto::KeyParts = [KeyPart { key: 5, x: -25, y: 0, w: 150, h: 100 }].into_iter().collect();
    left.ok(Request::SetLayout { start: 0, keys: keys.clone() });
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    let without = split_status(&mut left).digest;
    assert_ne!(without, digest);
    // The digest counts them: a keymap that differs only in them differs.
    left.ok(Request::SetKeyParts(iso.clone()));
    assert_ne!(split_status(&mut left).digest, without);
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.kb.request(Request::GetKeyParts), Response::KeyParts(iso));
    let (l, r) = (split_status(&mut left), split_status(&mut right));
    assert_eq!((l.sync, r.sync, l.digest), (SplitSync::Same, SplitSync::Same, r.digest));
}

#[test]
fn a_half_without_a_computer_keeps_what_it_fetched_through_a_power_cut() {
    let (mut left, mut right) = saved_pair();
    left.kb.set_usb(false);
    run_both(&mut left, &mut right, 300);
    right.set_keys(0, &[kc::A, kc::Z]);
    right.ok(Request::Save);
    // Asked at once, the half does not claim an agreement from before the save.
    assert_ne!(split_status(&mut right).sync, SplitSync::Same);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(split_status(&mut right).sync, SplitSync::Same);
    left.kb.set_cable(false);
    left.kb.reboot();
    left.kb.set_usb(true);
    // A half listens for the other one for a moment before it types alone.
    left.run(250);
    left.kb.set_key(1, true);
    left.run(10);
    assert_eq!(left.out(), ["00:1d"]);
}

#[test]
fn unsaved_changes_on_a_half_without_a_computer_do_not_block_the_other_half() {
    let (mut left, mut right) = saved_pair();
    // Edited, not saved, and then its USB cable is pulled: nobody can save this any more.
    left.set_keys(0, &[kc::N1]);
    left.kb.set_usb(false);
    run_both(&mut left, &mut right, 300);
    right.set_keys(0, &[kc::A, kc::Z]);
    right.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(split_status(&mut right).sync, SplitSync::Same);
    assert_eq!(left.first_actions(0)[..2], [Action::key(kc::A), Action::key(kc::Z)]);
}

#[test]
fn a_half_without_a_computer_hands_out_what_it_saved_not_what_it_left_unsaved() {
    let (mut left, mut right) = saved_pair();
    left.kb.set_cable(false);
    run_both(&mut left, &mut right, 400);
    left.set_keys(0, &[kc::Z]);
    left.ok(Request::Save);
    left.set_keys(0, &[kc::N1]);
    left.kb.set_usb(false);
    left.kb.set_cable(true);
    run_both(&mut left, &mut right, 2000);
    assert_eq!(right.first_actions(0)[0], Action::key(kc::Z));
    assert_eq!(left.first_actions(0)[0], Action::key(kc::Z));
    assert_eq!(split_status(&mut right).sync, SplitSync::Same);
}

#[test]
fn a_change_that_is_not_saved_stays_on_its_half() {
    let (mut left, mut right) = saved_pair();
    left.set_keys(0, &[kc::Z]);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.first_actions(0)[0], Action::key(kc::A));
    assert_eq!(split_status(&mut right).sync, SplitSync::Unknown);
}

#[test]
fn a_half_changed_while_apart_brings_the_other_up_to_date() {
    let (mut left, mut right) = saved_pair();
    left.kb.set_cable(false);
    run_both(&mut left, &mut right, 400);
    // The second half is the one that changes this time, twice.
    right.set_keys(0, &[kc::TAB]);
    right.ok(Request::Save);
    right.set_keys(0, &[kc::Z]);
    right.ok(Request::Save);
    // Both lose power before they meet again.
    left.kb.reboot();
    right.kb.reboot();
    left.kb.set_cable(true);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(left.first_actions(0)[0], Action::key(kc::Z));
    let (l, r) = (split_status(&mut left), split_status(&mut right));
    assert_eq!((l.sync, r.sync, l.revision, r.revision), (SplitSync::Same, SplitSync::Same, 3, 3));
}

#[test]
fn two_halves_changed_while_apart_wait_for_the_user() {
    let (mut left, mut right) = saved_pair();
    left.kb.set_cable(false);
    run_both(&mut left, &mut right, 400);
    left.set_keys(0, &[kc::TAB]);
    left.ok(Request::Save);
    right.set_keys(0, &[kc::Z]);
    right.ok(Request::Save);
    left.kb.set_cable(true);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(
        (split_status(&mut left).sync, split_status(&mut right).sync),
        (SplitSync::Conflict, SplitSync::Conflict)
    );
    assert_eq!(left.first_actions(0)[0], Action::key(kc::TAB));
    assert_eq!(right.first_actions(0)[0], Action::key(kc::Z));

    // Asked on the first half, the user keeps the other half's keymap.
    left.ok(Request::ResolveSplit { keep_this: false });
    run_both(&mut left, &mut right, 1500);
    assert_eq!(left.first_actions(0)[0], Action::key(kc::Z));
    assert_eq!((split_status(&mut left).sync, split_status(&mut right).sync), (SplitSync::Same, SplitSync::Same));
}

#[test]
fn the_user_can_keep_the_keymap_of_the_half_they_are_asked_on() {
    let (mut left, mut right) = saved_pair();
    left.kb.set_cable(false);
    run_both(&mut left, &mut right, 400);
    left.set_keys(0, &[kc::TAB]);
    left.ok(Request::Save);
    right.set_keys(0, &[kc::Z]);
    right.ok(Request::Save);
    left.kb.set_cable(true);
    run_both(&mut left, &mut right, 1500);
    left.ok(Request::ResolveSplit { keep_this: true });
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.first_actions(0)[0], Action::key(kc::TAB));
    assert_eq!(split_status(&mut right).sync, SplitSync::Same);
    // The choice is spent: the next change moves the usual way.
    right.set_keys(0, &[kc::N1]);
    right.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(left.first_actions(0)[0], Action::key(kc::N1));
}

#[test]
fn a_keymap_survives_a_noisy_cable() {
    let (mut left, mut right) = saved_pair();
    left.set_keys(0, &[kc::Z]);
    left.ok(Request::Save);
    for _ in 0..1500 {
        run_both(&mut left, &mut right, 1);
        right.kb.inject_link_bytes(&[0x4A, 0x07, 0x13]);
    }
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.first_actions(0)[0], Action::key(kc::Z));
}

#[test]
fn a_watching_configurator_sees_positions_of_the_whole_keyboard() {
    let (mut left, mut right) = split_pair();
    left.ok(Request::WatchKeys(true));
    right.ok(Request::WatchKeys(true));
    run_both(&mut left, &mut right, 10);
    left.events();
    right.events();
    right.kb.set_key(1, true);
    run_both(&mut left, &mut right, 10);
    let key = Event::Key { pos: 4, pressed: true };
    assert!(left.events().contains(&key));
    assert!(right.events().contains(&key));
}

#[test]
fn garbage_on_the_cable_is_ignored() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 10);
    // Noise, a frame with a wrong checksum claiming key 0 is down, an
    // impossible length, and a frame cut short.
    left.kb.inject_link_bytes(&[0xFF, 0x00, 0x4A, 0x03, 0x01, 0x03, 0x01, 0x00, 0x4A, 0xF0, 0x4A, 0x03, 0x01]);
    run_both(&mut left, &mut right, 10);
    assert!(left.out().is_empty());
    // The link recovers and real key presses still arrive.
    right.kb.set_key(1, true);
    run_both(&mut left, &mut right, 120);
    assert_eq!(left.out(), ["00:08"]);
}

#[test]
fn split_link_is_refused_where_the_chip_cannot_do_it() {
    let mut rig = Rig::wires(&[]);
    let hw = HardwareConfig {
        split: SplitConfig::Half { link: LinkConfig::Ble { main: true }, offset: 0 },
        ..hardware(MatrixConfig::None)
    };
    rig.refused(Request::SetHardware(hw), Error::Unsupported);
}

#[test]
fn a_held_pin_is_seen_as_grounded_by_the_board_at_the_other_end_of_a_wire() {
    let mut a = VirtualKeyboard::new(Wiring::direct(&[7]), [1; 8]);
    let mut b = VirtualKeyboard::new(Wiring::direct(&[7]), [2; 8]);
    VirtualKeyboard::connect_wired(&mut a, &mut b, &[(0, 1), (1, 0)]);
    let grounded = |kb: &mut VirtualKeyboard| {
        kb.advance(40);
        let mut assembler = jmk_proto::frame::Assembler::new();
        let mut last = None;
        for report in kb.take_reports() {
            if let Some(Ok(jmk_proto::DeviceMessage::Event(Event::Probe(contacts)))) = assembler.push(&report) {
                last = Some(contacts.to_vec());
            }
        }
        last
    };
    assert_eq!(b.request(Request::StartProbe((0..10).collect())), Response::Ok);
    assert_eq!(grounded(&mut b), None);

    assert_eq!(a.request(Request::HoldLow(Some(0))), Response::Ok);
    assert_eq!(grounded(&mut b), Some(vec![Contact::Ground(1)]));
    // Holding another pin lets go of the first.
    assert_eq!(a.request(Request::HoldLow(Some(1))), Response::Ok);
    assert_eq!(grounded(&mut b), Some(vec![Contact::Ground(0)]));
    assert_eq!(a.request(Request::HoldLow(Some(5))), Response::Ok);
    assert_eq!(grounded(&mut b), Some(vec![]));

    // A held pin stops the keys; letting go brings them back.
    a.request(Request::SetHardware(direct(&[7])));
    a.request(Request::SetActions { layer: 0, pos: 0, actions: [Action::key(kc::A)].into_iter().collect() });
    assert_eq!(a.request(Request::HoldLow(Some(0))), Response::Ok);
    a.set_key(0, true);
    a.advance(10);
    assert!(a.take_host_events().is_empty());
    assert_eq!(a.request(Request::HoldLow(None)), Response::Ok);
    a.advance(10);
    assert_eq!(a.take_host_events().len(), 1);
    // Reserved pins are never driven.
    let mut hw = direct(&[7]);
    hw.reserved_pins = [3].into_iter().collect();
    a.request(Request::SetHardware(hw));
    assert_eq!(a.request(Request::HoldLow(Some(3))), Response::Error(Error::ReservedPin(3)));
}

fn lighting(keys: Effect, underglow: Effect) -> LightingConfig {
    let zone = |effect| LightZone { effect, hue: 0, sat: 255, val: 255, speed: 100 };
    let leds = [Led { key: 0, x: 0, y: 0 }, Led { key: 1, x: 128, y: 0 }, Led { key: Led::UNDERGLOW, x: 255, y: 0 }];
    LightingConfig {
        pin: Some(9),
        order: ColorOrder::Grb,
        limit: 255,
        leds: leds.into_iter().collect(),
        keys: zone(keys),
        underglow: zone(underglow),
    }
}

#[test]
fn lights_show_each_zones_colour_in_the_chains_order() {
    let mut rig = Rig::wires(&[Wire::Ground(2), Wire::Ground(3)]);
    rig.ok(Request::SetHardware(direct(&[2, 3])));
    let mut config = lighting(Effect::Solid, Effect::Off);
    config.limit = 51;
    rig.ok(Request::SetLighting(config.clone()));
    rig.run(30);
    // Red at a fifth of full brightness, sent green first.
    assert_eq!(rig.kb.pins().lights(), [[0, 51, 0], [0, 51, 0], [0, 0, 0]]);

    config.order = ColorOrder::Rgb;
    config.underglow = LightZone { effect: Effect::Solid, hue: 0, sat: 0, val: 255, speed: 0 };
    rig.ok(Request::SetLighting(config));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights(), [[51, 0, 0], [51, 0, 0], [51, 51, 51]]);
}

#[test]
fn lights_that_are_given_up_go_dark() {
    // A chain keeps the colours it was last sent: issue #13, where the light
    // stayed on after its pin was changed to a wrong one.
    let mut rig = Rig::wires(&[Wire::Ground(2), Wire::Ground(3)]);
    rig.ok(Request::SetHardware(direct(&[2, 3])));
    let mut config = lighting(Effect::Solid, Effect::Solid);
    rig.ok(Request::SetLighting(config.clone()));
    rig.run(30);
    let red = [0, 255, 0];
    assert_eq!(rig.kb.pins().chain(9), [red; 3]);

    // Fewer lights: the ones left off go dark.
    config.leds.truncate(1);
    rig.ok(Request::SetLighting(config.clone()));
    rig.run(30);
    assert_eq!(rig.kb.pins().chain(9), [red, [0; 3], [0; 3]]);

    // Another data pin: the chain on the old one goes dark.
    config.pin = Some(10);
    rig.ok(Request::SetLighting(config.clone()));
    rig.run(30);
    assert_eq!(rig.kb.pins().chain(9), [[0; 3]; 3]);
    assert_eq!(rig.kb.pins().chain(10), [red]);

    // No lights at all.
    config.leds.clear();
    rig.ok(Request::SetLighting(config));
    rig.run(30);
    assert_eq!(rig.kb.pins().chain(10), [[0; 3]]);
}

#[test]
fn a_pressed_key_lights_its_own_light_and_the_underglow() {
    let mut rig = Rig::wires(&[Wire::Ground(2), Wire::Ground(3)]);
    rig.ok(Request::SetHardware(direct(&[2, 3])));
    rig.ok(Request::SetLighting(lighting(Effect::Reactive, Effect::Reactive)));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights(), [[0, 0, 0]; 3]);
    rig.kb.set_key(1, true);
    rig.run(25);
    let lit = rig.kb.pins().lights();
    assert_eq!(lit[0], [0, 0, 0]);
    assert!(lit[1][1] > 150 && lit[2][1] > 150, "{lit:?}");
    rig.run(1000);
    assert_eq!(rig.kb.pins().lights(), [[0, 0, 0]; 3]);
}

#[test]
fn one_light_can_be_shown_alone_to_find_it() {
    let mut rig = Rig::wires(&[Wire::Ground(2)]);
    rig.ok(Request::SetLighting(lighting(Effect::Solid, Effect::Solid)));
    rig.ok(Request::IdentifyLed(Some(2)));
    rig.run(30);
    let lit = rig.kb.pins().lights();
    assert_eq!((lit[0], lit[1]), ([0; 3], [0; 3]));
    assert!(lit[2].iter().all(|part| *part > 0));
    rig.refused(Request::IdentifyLed(Some(3)), Error::OutOfRange);
    rig.ok(Request::IdentifyLed(None));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [0, 255, 0]);
}

#[test]
fn the_light_pin_cannot_double_as_a_key_pin() {
    let mut rig = Rig::wires(&[Wire::Ground(2)]);
    rig.ok(Request::SetHardware(direct(&[2, 3])));
    let mut config = lighting(Effect::Solid, Effect::Off);
    config.pin = Some(3);
    rig.refused(Request::SetLighting(config.clone()), Error::DuplicatePin(3));
    config.pin = Some(9);
    rig.ok(Request::SetLighting(config));
    rig.refused(Request::SetHardware(direct(&[2, 9])), Error::DuplicatePin(9));
    rig.refused(Request::StartProbe(pins(&[2, 9])), Error::ReservedPin(9));
    rig.refused(Request::HoldLow(Some(9)), Error::ReservedPin(9));
    // The data pin belongs to the light driver; scanning leaves it alone.
    rig.run(50);
    assert!(!rig.kb.pins().touched().contains(&9));
}

#[test]
fn lighting_is_saved_and_a_save_from_before_lighting_still_loads() {
    let mut rig = Rig::wires(&[Wire::Ground(2)]);
    rig.ok(Request::SetHardware(direct(&[2])));
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetLighting), Response::Lighting(LightingConfig::NONE));

    let config = lighting(Effect::Rainbow, Effect::Breathing);
    rig.ok(Request::SetLighting(config.clone()));
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetLighting), Response::Lighting(config));
    assert_eq!(rig.kb.request(Request::GetHardware), Response::Hardware(direct(&[2])));
    // The chain is driven again after the restart without being asked.
    rig.run(30);
    assert_eq!(rig.kb.pins().lights().len(), 3);
}

#[test]
fn what_the_lights_show_follows_to_the_other_half() {
    let (mut left, mut right) = saved_pair();
    for half in [&mut left, &mut right] {
        half.ok(Request::SetLighting(lighting(Effect::Off, Effect::Off)));
        half.ok(Request::Save);
    }
    run_both(&mut left, &mut right, 1000);
    let mut wanted = lighting(Effect::Breathing, Effect::Solid);
    // The chain is each half's own: this one has a light fewer.
    wanted.leds.pop();
    left.ok(Request::SetLighting(wanted.clone()));
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    let Response::Lighting(got) = right.kb.request(Request::GetLighting) else { panic!() };
    assert_eq!((got.keys, got.underglow), (wanted.keys, wanted.underglow));
    assert_eq!(got.leds.len(), 3);
    assert_eq!((split_status(&mut left).sync, split_status(&mut right).sync), (SplitSync::Same, SplitSync::Same));
}

#[test]
fn the_lights_of_both_halves_answer_to_keys_of_either_and_move_as_one() {
    let (mut left, mut right) = saved_pair();
    // The right half has been running for half a breath longer.
    right.kb.advance(1160);
    let mut slow = lighting(Effect::Breathing, Effect::Reactive);
    slow.keys.speed = 10;
    for half in [&mut left, &mut right] {
        half.ok(Request::SetLighting(slow.clone()));
    }
    for _ in 0..5 {
        run_both(&mut left, &mut right, 300);
        let level = |rig: &Rig| rig.kb.pins().lights()[0][1] as i32;
        assert!((level(&left) - level(&right)).abs() <= 4, "breathing in step: {} and {}", level(&left), level(&right));
    }

    // A key of the half that types lights the other half's underglow too,
    // and the other way round.
    for (typed_on_left, key) in [(true, 0), (false, 1)] {
        run_both(&mut left, &mut right, 700);
        assert_eq!((left.kb.pins().lights()[2], right.kb.pins().lights()[2]), ([0; 3], [0; 3]));
        if typed_on_left { &mut left } else { &mut right }.kb.set_key(key, true);
        run_both(&mut left, &mut right, 60);
        assert_ne!(left.kb.pins().lights()[2], [0; 3]);
        assert_ne!(right.kb.pins().lights()[2], [0; 3]);
        if typed_on_left { &mut left } else { &mut right }.kb.set_key(key, false);
    }
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const DARK: [u8; 3] = [0, 0, 0];

/// A pattern as a request, each step a colour, its time and its lights.
fn pattern(repeats: u8, fade_ms: u16, steps: &[([u8; 3], u16, LightingPatternZone)]) -> LightingPattern {
    let steps = steps.iter().map(|&(color, ms, zone)| LightingPatternStep { color, ms, zone }).collect();
    LightingPattern { repeats, fade_ms, steps }
}

/// Blue for 100 ms, dark for 100, all the lights, `repeats` times.
fn blue_blinks(repeats: u8) -> LightingPattern {
    pattern(repeats, 0, &[(BLUE, 100, LightingPatternZone::All), (DARK, 100, LightingPatternZone::All)])
}

/// Load `pattern` into `rig` and play it.
fn play(rig: &mut Rig, pattern: LightingPattern) {
    rig.ok(Request::LoadLightingPattern(pattern));
    rig.ok(Request::PlayLightingPattern);
}

/// Three lights (two keys, one underglow) at full brightness, sent in RGB
/// order so what they show reads as it is.
fn lit(keys: LightZone, underglow: LightZone) -> LightingConfig {
    LightingConfig { order: ColorOrder::Rgb, keys, underglow, ..lighting(Effect::Off, Effect::Off) }
}

fn solid(rgb_hue: u8) -> LightZone {
    LightZone { effect: Effect::Solid, hue: rgb_hue, sat: 255, val: 255, speed: 0 }
}

fn dark_zone() -> LightZone {
    LightZone { effect: Effect::Off, ..solid(0) }
}

/// A board with the three lights, showing `config`.
fn lit_board(config: &LightingConfig) -> Rig {
    let mut rig = Rig::wires(&[Wire::Ground(2), Wire::Ground(3)]);
    rig.ok(Request::SetHardware(direct(&[2, 3])));
    rig.ok(Request::SetLighting(config.clone()));
    rig.run(30);
    rig
}

/// Run `rig` on to `at` ms, `now` being where it is, and check the lights.
fn check_at(rig: &mut Rig, now: &mut u64, at: u64, wanted: [[u8; 3]; 3]) {
    rig.run(at - *now);
    *now = at;
    assert_eq!(rig.kb.pins().lights(), wanted, "{at} ms in");
}

#[test]
fn a_pattern_plays_over_the_lights_then_they_show_what_they_did() {
    let config = lit(solid(0), dark_zone());
    let mut rig = lit_board(&config);
    let normal = [RED, RED, DARK];
    assert_eq!(rig.kb.pins().lights(), normal);

    play(&mut rig, blue_blinks(2));
    let mut now = 0;
    // Each step lasts its time; "dark" is a colour of the pattern, and the
    // lights' own picture is back only once it ends, after two rounds.
    for (at, wanted) in [(50, [BLUE; 3]), (150, [DARK; 3]), (250, [BLUE; 3]), (350, [DARK; 3]), (450, normal)] {
        check_at(&mut rig, &mut now, at, wanted);
    }
    // Not a setting: the lighting is as it was.
    let Response::Lighting(after) = rig.kb.request(Request::GetLighting) else { panic!() };
    assert_eq!(after, config);
}

#[test]
fn each_step_colours_its_own_lights_and_the_others_keep_theirs() {
    let mut rig = lit_board(&lit(solid(0), solid(0)));
    play(
        &mut rig,
        pattern(1, 0, &[(GREEN, 100, LightingPatternZone::Keys), (BLUE, 100, LightingPatternZone::Underglow)]),
    );
    let mut now = 0;
    // The underglow shows its own red until a step reaches it; the keys
    // keep their green after.
    check_at(&mut rig, &mut now, 50, [GREEN, GREEN, RED]);
    check_at(&mut rig, &mut now, 150, [GREEN, GREEN, BLUE]);
    check_at(&mut rig, &mut now, 250, [RED, RED, RED]);
}

#[test]
fn a_step_fades_into_its_colour() {
    let mut rig = lit_board(&lit(dark_zone(), dark_zone()));
    play(&mut rig, pattern(1, 200, &[([200, 0, 0], 400, LightingPatternZone::All)]));
    rig.run(100);
    let half = rig.kb.pins().lights()[0][0];
    assert!((60..=140).contains(&half), "about half way at 100 of 200 ms: {half}");
    rig.run(150);
    assert_eq!(rig.kb.pins().lights()[0], [200, 0, 0]);
}

#[test]
fn a_pattern_of_no_repeats_plays_until_it_is_ended() {
    let mut rig = lit_board(&lit(solid(0), dark_zone()));
    play(&mut rig, blue_blinks(0));
    let mut now = 0;
    check_at(&mut rig, &mut now, 10_050, [BLUE; 3]);
    check_at(&mut rig, &mut now, 10_150, [DARK; 3]);
    rig.ok(Request::StopLightingPattern);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights(), [RED, RED, DARK]);
}

#[test]
fn an_indicator_showing_its_state_stays_above_a_pattern() {
    let mut rig = lit_board(&lit(dark_zone(), dark_zone()));
    // The first light shows caps lock, in white.
    let caps = Indicator { led: 0, shows: Shows::CapsLock, hue: 0, sat: 0 };
    rig.ok(Request::SetIndicators(indicators(None, &[caps])));
    play(&mut rig, pattern(0, 0, &[(BLUE, 1000, LightingPatternZone::All)]));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights(), [BLUE; 3], "its state off, it joins the pattern");
    rig.kb.set_locks(0b010);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights(), [[255; 3], BLUE, BLUE]);
    rig.kb.set_locks(0);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights(), [BLUE; 3]);
}

#[test]
fn a_pattern_keeps_to_the_brightness_limit() {
    let mut rig = lit_board(&LightingConfig { limit: 51, ..lit(dark_zone(), dark_zone()) });
    play(&mut rig, blue_blinks(1));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights(), [[0, 0, 51]; 3]);
}

#[test]
fn a_pattern_that_would_never_show_is_refused() {
    let mut rig = lit_board(&lit(dark_zone(), dark_zone()));
    let refused = |rig: &mut Rig, pattern| rig.kb.request(Request::LoadLightingPattern(pattern));
    assert_eq!(refused(&mut rig, pattern(1, 0, &[])), Response::Error(Error::OutOfRange));
    let instant = pattern(1, 0, &[(BLUE, 0, LightingPatternZone::All), (DARK, 0, LightingPatternZone::Keys)]);
    assert_eq!(refused(&mut rig, instant), Response::Error(Error::OutOfRange));
    // Nothing to play.
    assert_eq!(rig.kb.request(Request::PlayLightingPattern), Response::Error(Error::OutOfRange));
}

#[test]
fn a_pattern_plays_on_both_halves_in_step_and_ends_on_both() {
    let (mut left, mut right) = saved_pair();
    run_both(&mut left, &mut right, 1500);
    // Each half has its own chain, showing red.
    for half in [&mut left, &mut right] {
        half.ok(Request::SetLighting(lit(solid(0), solid(0))));
    }
    run_both(&mut left, &mut right, 60);
    let both = |left: &Rig, right: &Rig| (left.kb.pins().lights(), right.kb.pins().lights());

    // Given to the half that does not type: the other half pulls the
    // pattern from it, and both start once it has.
    play(&mut right, blue_blinks(3));
    let mut waited = 0;
    while left.kb.pins().lights() == [RED; 3] {
        run_both(&mut left, &mut right, 1);
        waited += 1;
        assert!(waited < 300, "the other half never started");
    }
    assert_eq!(both(&left, &right), (vec![BLUE; 3], vec![BLUE; 3]), "both start together");
    // Within a frame of the start; the phases from there, in step.
    for wanted in [BLUE, DARK, BLUE] {
        run_both(&mut left, &mut right, 50);
        assert_eq!(both(&left, &right), (vec![wanted; 3], vec![wanted; 3]));
        run_both(&mut left, &mut right, 50);
    }

    // Stopped on the other half, it stops on both.
    left.ok(Request::StopLightingPattern);
    run_both(&mut left, &mut right, 60);
    assert_eq!(both(&left, &right), (vec![RED; 3], vec![RED; 3]));
    run_both(&mut left, &mut right, 1000);
    assert_eq!(right.kb.pins().lights(), [RED; 3], "and it does not come back");

    // Loaded once, played again with a request of a few bytes.
    right.ok(Request::PlayLightingPattern);
    run_both(&mut left, &mut right, 100);
    assert_eq!(both(&left, &right), (vec![BLUE; 3], vec![BLUE; 3]));
}

#[test]
fn a_ripple_runs_from_the_pressed_key_across_both_halves() {
    let (mut left, mut right) = saved_pair();
    // Six keys in a row, a gap between the halves: their middles sit at
    // 18, 55, 91 (left) and 164, 200, 237 (right) across.
    let key = |x| KeyGeometry { x, y: 0, w: 100, h: 100, r: 0 };
    let row = [key(0), key(100), key(200), key(400), key(500), key(600)];
    left.ok(Request::SetLayout { start: 0, keys: row.into_iter().collect() });
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    let lit_under = |keys: [u8; 3], xs: [u8; 3]| {
        let mut config = lighting(Effect::Ripple, Effect::Off);
        config.leds = keys.into_iter().zip(xs).map(|(key, x)| Led { key, x, y: 18 }).collect();
        config
    };
    left.ok(Request::SetLighting(lit_under([0, 1, 2], [18, 55, 91])));
    right.ok(Request::SetLighting(lit_under([3, 4, 5], [164, 200, 237])));
    right.ok(Request::SetLightPower(Some(20)));
    run_both(&mut left, &mut right, 100);
    assert!(!right.kb.pins().drives_high(20), "dark chains get no power");

    left.kb.set_key(0, true);
    let bright = |rig: &Rig| rig.kb.pins().lights().iter().map(|rgb| rgb[1]).collect::<Vec<_>>();
    run_both(&mut left, &mut right, 60);
    assert!(bright(&left)[0] > 150, "{:?}", bright(&left));
    assert_eq!(bright(&right), [0, 0, 0]);
    // About 300 units a second at speed 100: past the right half's first
    // light first, its last one later, the left half's dark by then.
    run_both(&mut left, &mut right, 440);
    let (l, r) = (bright(&left), bright(&right));
    assert!(r[0] > 0 && r[2] == 0 && l[0] == 0, "{l:?} {r:?}");
    assert!(right.kb.pins().drives_high(20));
    run_both(&mut left, &mut right, 250);
    let r = bright(&right);
    assert!(r[2] > 0 && r[0] == 0, "{r:?}");
    // Dark again, and the power off once it stayed dark a while.
    run_both(&mut left, &mut right, 1500);
    assert_eq!(bright(&right), [0, 0, 0]);
    run_both(&mut left, &mut right, 3000);
    assert!(!right.kb.pins().drives_high(20));
}

#[test]
fn the_light_power_pin_is_kept_apart_from_the_wiring() {
    let mut rig = Rig::wires(&[Wire::Ground(2), Wire::Ground(3)]);
    rig.ok(Request::SetHardware(direct(&[2, 3])));
    assert_eq!(rig.kb.request(Request::SetLightPower(Some(3))), Response::Error(Error::DuplicatePin(3)));
    rig.ok(Request::SetLightPower(Some(20)));
    assert_eq!(rig.kb.request(Request::GetLightPower), Response::LightPower(Some(20)));
    rig.ok(Request::SetLighting(lighting(Effect::Solid, Effect::Off)));
    rig.run(30);
    assert!(rig.kb.pins().drives_high(20));
    rig.ok(Request::SetLightPower(None));
    rig.run(30);
    assert!(!rig.kb.pins().drives_high(20));
}

fn indicators(pin: Option<Pin>, list: &[Indicator]) -> Indicators {
    Indicators { pin, active_low: false, list: list.iter().copied().collect() }
}

#[test]
fn one_light_shows_the_top_layers_colour_and_caps_lock_over_it_dimmed() {
    let mut rig = Rig::wires(&[Wire::Ground(2), Wire::Ground(3)]);
    rig.ok(Request::SetHardware(direct(&[2, 3])));
    rig.ok(Request::SetLayerCount(2));
    rig.ok(Request::SetActions {
        layer: 0,
        pos: 0,
        actions: [Action::Basic(Basic::MomentaryLayer(1))].into_iter().collect(),
    });
    rig.ok(Request::SetLighting(lighting(Effect::Solid, Effect::Off)));
    // The first light: the top layer's colour, and white at half over it
    // while caps lock is on.
    let layer = Indicator { led: 0, shows: Shows::TopLayer, hue: 0, sat: 0 };
    let caps = Indicator { led: 0, shows: Shows::CapsLock, hue: 0, sat: 0 };
    rig.ok(Request::SetIndicators(indicators(None, &[layer, caps])));
    rig.ok(Request::SetIndicatorLevels([255, 128].into_iter().collect()));
    rig.run(30);
    // On the base, which has no colour, it keeps its effect (red, as GRB).
    assert_eq!(rig.kb.pins().lights()[0], [0, 255, 0]);

    // Layer 1 has no colour of its own: the first one, amber.
    rig.kb.set_key(0, true);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [167, 255, 11]);
    rig.kb.set_locks(0b010);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [128, 128, 128]);
    rig.kb.set_locks(0);

    // A colour chosen for layer 1, the fourth: red.
    rig.ok(Request::SetLayerColors([0, 4].into_iter().collect()));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [73, 255, 73]);
    rig.kb.set_key(0, false);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [0, 255, 0]);

    // The base given a colour shows it too; the levels are saved.
    rig.ok(Request::SetLayerColors([4, 4].into_iter().collect()));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [73, 255, 73]);
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(
        rig.kb.request(Request::GetIndicatorLevels),
        Response::IndicatorLevels([255, 128].into_iter().collect())
    );
}

#[test]
fn a_light_shows_caps_lock_or_a_layer_instead_of_its_effect() {
    let mut rig = Rig::wires(&[Wire::Ground(2), Wire::Ground(3)]);
    rig.ok(Request::SetHardware(HardwareConfig { reserved_pins: pins(&[25]), ..direct(&[2, 3]) }));
    rig.ok(Request::SetLayerCount(2));
    rig.ok(Request::SetActions {
        layer: 0,
        pos: 0,
        actions: [Action::Basic(Basic::MomentaryLayer(1))].into_iter().collect(),
    });
    rig.ok(Request::SetLighting(lighting(Effect::Solid, Effect::Off)));
    // The first light of the chain turns blue with caps lock; the board's
    // own light, on a reserved pin, is on while layer 1 is.
    let caps = Indicator { led: 0, shows: Shows::CapsLock, hue: 172, sat: 255 };
    let layer = Indicator { led: Indicator::BOARD, shows: Shows::Layer(1), hue: 0, sat: 0 };
    let wanted = indicators(Some(25), &[caps, layer]);
    rig.ok(Request::SetIndicators(wanted.clone()));
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [0, 255, 0]);
    assert!(!rig.kb.pins().drives_high(25));

    rig.kb.set_locks(0b010);
    rig.kb.set_key(0, true);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[..2], [[0, 0, 255], [0, 255, 0]]);
    assert!(rig.kb.pins().drives_high(25));
    rig.kb.set_locks(0);
    rig.kb.set_key(0, false);
    rig.run(30);
    assert_eq!(rig.kb.pins().lights()[0], [0, 255, 0]);
    assert!(!rig.kb.pins().drives_high(25));

    // A light that is lit by a low pin; it is saved with the rest.
    rig.ok(Request::SetIndicators(Indicators { active_low: true, ..wanted.clone() }));
    rig.run(30);
    assert!(rig.kb.pins().drives_high(25));
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetIndicators), Response::Indicators(Indicators { active_low: true, ..wanted }));

    // Its pin cannot be a key's or the chain's, and is never probed.
    rig.refused(Request::SetIndicators(indicators(Some(3), &[])), Error::DuplicatePin(3));
    rig.refused(Request::SetIndicators(indicators(Some(9), &[])), Error::DuplicatePin(9));
    rig.refused(Request::StartProbe(pins(&[24, 25])), Error::ReservedPin(25));
}

#[test]
fn the_half_that_does_not_type_shows_the_layers_and_locks_of_the_one_that_does() {
    let (mut left, mut right) = saved_pair();
    for half in [&mut left, &mut right] {
        half.ok(Request::SetLayerCount(2));
        half.ok(Request::SetActions {
            layer: 0,
            pos: 0,
            actions: [Action::Basic(Basic::MomentaryLayer(1))].into_iter().collect(),
        });
    }
    let on_layer = Indicator { led: Indicator::BOARD, shows: Shows::Layer(1), hue: 0, sat: 0 };
    let on_caps = Indicator { led: Indicator::BOARD, shows: Shows::CapsLock, hue: 0, sat: 0 };
    right.ok(Request::SetIndicators(indicators(Some(20), &[on_layer, on_caps])));
    run_both(&mut left, &mut right, 600);
    assert!(!right.kb.pins().drives_high(20));

    left.kb.set_key(0, true);
    run_both(&mut left, &mut right, 40);
    assert!(right.kb.pins().drives_high(20), "the layer held on the other half");
    left.kb.set_key(0, false);
    run_both(&mut left, &mut right, 40);
    assert!(!right.kb.pins().drives_high(20));
    left.kb.set_locks(0b010);
    run_both(&mut left, &mut right, 40);
    assert!(right.kb.pins().drives_high(20), "caps lock, which only the typing half hears of");
}

#[test]
fn macro_names_are_saved_and_follow_to_the_other_half() {
    let mut rig = Rig::wires(&[Wire::Ground(2)]);
    rig.ok(Request::SetHardware(direct(&[2])));
    let name = |text: &str| -> jmk_proto::String<16> { text.try_into().unwrap() };
    assert_eq!(rig.kb.request(Request::GetMacroName { index: 3 }), Response::MacroName(name("")));
    // A keymap without names reads the same as before macros had any.
    let unnamed = split_status(&mut rig).digest;
    rig.ok(Request::SetMacroName { index: 3, name: name("Copy all") });
    assert_ne!(split_status(&mut rig).digest, unnamed);
    rig.ok(Request::SetMacroName { index: 3, name: name("") });
    assert_eq!(split_status(&mut rig).digest, unnamed);
    rig.ok(Request::SetMacroName { index: 3, name: name("Copy all") });
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetMacroName { index: 3 }), Response::MacroName(name("Copy all")));
    assert_eq!(rig.kb.request(Request::GetMacroName { index: 16 }), Response::Error(Error::OutOfRange));

    let (mut left, mut right) = saved_pair();
    left.ok(Request::SetMacroName { index: 0, name: name("Hello") });
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.kb.request(Request::GetMacroName { index: 0 }), Response::MacroName(name("Hello")));
}

#[test]
fn letter_rows_are_saved_and_follow_to_the_other_half() {
    let mut rig = Rig::wires(&[Wire::Ground(2)]);
    rig.ok(Request::SetHardware(direct(&[2])));
    let rows = |top: &[u8]| -> jmk_proto::LetterRows {
        [top.iter().copied().collect(), [7, 8].into_iter().collect(), Default::default()]
    };
    assert_eq!(rig.kb.request(Request::GetLetterRows), Response::LetterRows(Default::default()));
    // A keyboard that was never told reads the same as before the rows existed.
    let untold = split_status(&mut rig).digest;
    rig.ok(Request::SetLetterRows(rows(&[0, 1, 2])));
    assert_ne!(split_status(&mut rig).digest, untold);
    rig.ok(Request::SetLetterRows(Default::default()));
    assert_eq!(split_status(&mut rig).digest, untold);
    rig.ok(Request::SetLetterRows(rows(&[0, 1, 2])));
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetLetterRows), Response::LetterRows(rows(&[0, 1, 2])));

    let (mut left, mut right) = saved_pair();
    left.ok(Request::SetLetterRows(rows(&[4, 5])));
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.kb.request(Request::GetLetterRows), Response::LetterRows(rows(&[4, 5])));
}

#[test]
fn combo_options_are_saved_and_follow_to_the_other_half() {
    use jmk_core::{
        Action,
        Combo,
        ComboOptions,
    };
    let combo =
        |keys: &[u16]| Combo { keys: keys.iter().copied().collect(), action: Action::key(0x29), timeout_ms: 50 };
    let set = |layers: u32, sequence: bool| {
        Request::SetComboOptions([ComboOptions { layers, sequence }].into_iter().collect())
    };
    let got =
        |layers: u32, sequence: bool| Response::ComboOptions([ComboOptions { layers, sequence }].into_iter().collect());
    let mut rig = Rig::wires(&[Wire::Ground(2)]);
    rig.ok(Request::SetHardware(direct(&[2])));
    assert_eq!(rig.kb.request(Request::GetComboOptions), Response::ComboOptions(Default::default()));
    // Options need a combo to belong to.
    assert_eq!(rig.kb.request(set(0b10, true)), Response::Error(Error::OutOfRange));

    // A combo of more keys than firmware before the options could hold.
    rig.ok(Request::SetCombos([combo(&[0, 1, 2, 3, 4, 5, 6, 7])].into_iter().collect()));
    // Without options the keymap reads the same as before they existed.
    let plain = split_status(&mut rig).digest;
    rig.ok(set(0b10, true));
    assert_ne!(split_status(&mut rig).digest, plain);
    rig.ok(set(0, false));
    assert_eq!(split_status(&mut rig).digest, plain);
    rig.ok(set(0b10, true));
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(rig.kb.request(Request::GetComboOptions), got(0b10, true));
    // Taking the combo away takes its options along.
    rig.ok(Request::SetCombos(Default::default()));
    assert_eq!(rig.kb.request(Request::GetComboOptions), Response::ComboOptions(Default::default()));

    let (mut left, mut right) = saved_pair();
    left.ok(Request::SetCombos([combo(&[0, 1])].into_iter().collect()));
    left.ok(set(0b100, true));
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.kb.request(Request::GetComboOptions), got(0b100, true));
}

#[test]
fn layers_that_go_with_others_are_saved_and_follow_to_the_other_half() {
    let (mut left, mut right) = saved_pair();
    let with = [0, 0, 0, 0b110, 0, 0, 0, 0];
    for half in [&mut left, &mut right] {
        half.ok(Request::SetLayerCount(4));
        half.ok(Request::SetActions {
            layer: 0,
            pos: 0,
            actions: [Action::Basic(Basic::MomentaryLayer(1)), Action::Basic(Basic::MomentaryLayer(2))]
                .into_iter()
                .collect(),
        });
        half.ok(Request::SetActions { layer: 3, pos: 3, actions: [Action::key(kc::Z)].into_iter().collect() });
        half.ok(Request::Save);
    }
    run_both(&mut left, &mut right, 1000);
    left.ok(Request::SetLayersWith(with));
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 1500);
    assert_eq!(right.kb.request(Request::GetLayersWith), Response::LayersWith(with));
    right.kb.reboot();
    assert_eq!(right.kb.request(Request::GetLayersWith), Response::LayersWith(with));
    run_both(&mut left, &mut right, 600);

    // Both layer keys on the left half, the key on the right.
    left.out();
    left.kb.set_key(0, true);
    left.kb.set_key(1, true);
    run_both(&mut left, &mut right, 10);
    right.kb.set_key(0, true);
    run_both(&mut left, &mut right, 10);
    assert_eq!(left.out(), ["00:1d"]);
}

#[test]
fn layer_colors_are_saved() {
    let mut rig = Rig::wires(&[Wire::Ground(2)]);
    rig.ok(Request::SetHardware(direct(&[2])));
    assert_eq!(rig.kb.request(Request::GetLayerColors), Response::LayerColors([0; 8].into_iter().collect()));
    rig.ok(Request::SetLayerColors([0, 3, 7].into_iter().collect()));
    rig.ok(Request::Save);
    rig.kb.reboot();
    assert_eq!(
        rig.kb.request(Request::GetLayerColors),
        Response::LayerColors([0, 3, 7, 0, 0, 0, 0, 0].into_iter().collect())
    );
}

// --- Requests for the other half, over the cable -----------------------------

/// A request in the bytes it takes over USB, ready for `Request::Peer`.
fn for_peer(request: &Request) -> Request {
    let mut buf = [0u8; jmk_proto::MAX_MESSAGE];
    Request::Peer(postcard::to_slice(request, &mut buf).unwrap().iter().copied().collect())
}

/// What came back from the other half since the last call.
fn from_peer(rig: &mut Rig) -> Vec<jmk_proto::DeviceMessage> {
    rig.events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Peer(bytes) => Some(postcard::from_bytes(&bytes).expect("the other half sends whole messages")),
            _ => None,
        })
        .collect()
}

/// Pass a request on to the right half and wait for its answer.
fn ask_right(left: &mut Rig, right: &mut Rig, request: Request) -> Response {
    left.ok(for_peer(&request));
    for _ in 0..200 {
        run_both(left, right, 10);
        if let Some(jmk_proto::DeviceMessage::Response(response)) = from_peer(left).pop() {
            return response;
        }
    }
    panic!("no answer from the other half");
}

#[test]
fn the_other_half_answers_over_the_cable() {
    let (mut left, mut right) = split_pair();
    right.kb.set_usb(false);
    run_both(&mut left, &mut right, 600);
    match ask_right(&mut left, &mut right, Request::GetInfo) {
        Response::Info(info) => assert_eq!(info.uid, [2; 8]),
        other => panic!("unexpected answer {other:?}"),
    }
    // Long answers come in several parts.
    let layout: jmk_proto::Vec<KeyGeometry, 16> =
        (0..16).map(|i| KeyGeometry { x: i * 100, y: 0, w: 100, h: 100, r: 0 }).collect();
    assert_eq!(ask_right(&mut left, &mut right, Request::SetLayout { start: 0, keys: layout.clone() }), Response::Ok);
    match ask_right(&mut left, &mut right, Request::GetLayout { start: 0 }) {
        Response::Layout { keys, .. } => assert_eq!(keys, layout),
        other => panic!("unexpected answer {other:?}"),
    }
}

#[test]
fn the_other_half_can_be_set_up_over_the_cable() {
    let (mut left, mut right) = split_pair();
    right.kb.set_usb(false);
    run_both(&mut left, &mut right, 600);
    // Swap the halves round: the right one goes first.
    let link = LinkConfig::Uart { tx: 0, rx: 1 };
    let first = HardwareConfig { split: SplitConfig::Half { link, offset: 0 }, ..direct(&[2, 3, 4]) };
    assert_eq!(ask_right(&mut left, &mut right, Request::SetHardware(first)), Response::Ok);
    assert_eq!(ask_right(&mut left, &mut right, Request::Save), Response::Ok);
    right.kb.reboot();
    right.kb.set_usb(false);
    match right.kb.request(Request::GetHardware) {
        Response::Hardware(hardware) => assert_eq!(hardware.split.offset(), 0),
        other => panic!("unexpected reply {other:?}"),
    }
}

#[test]
fn a_lost_answer_is_asked_for_again_and_the_request_runs_once() {
    let (mut left, mut right) = split_pair();
    right.kb.set_usb(false);
    run_both(&mut left, &mut right, 600);
    let step = MacroStep::Tap(kc::A);
    let request = Request::SetMacro { index: 0, start: 0, steps: [step].into_iter().collect() };
    left.ok(for_peer(&request));
    // The request gets through (sent on this millisecond, read on the
    // next), the answer does not.
    run_both(&mut left, &mut right, 1);
    right.kb.set_cable(false);
    run_both(&mut left, &mut right, 40);
    right.kb.set_cable(true);
    let mut answers = vec![];
    for _ in 0..100 {
        run_both(&mut left, &mut right, 10);
        answers.extend(from_peer(&mut left));
    }
    assert_eq!(answers, [jmk_proto::DeviceMessage::Response(Response::Ok)]);
    match right.kb.request(Request::GetMacro { index: 0, start: 0 }) {
        Response::Macro { total, .. } => assert_eq!(total, 1),
        other => panic!("unexpected reply {other:?}"),
    }
}

#[test]
fn the_other_half_reports_its_keys_over_the_cable_when_asked() {
    let (mut left, mut right) = split_pair();
    right.kb.set_usb(false);
    run_both(&mut left, &mut right, 600);
    assert_eq!(ask_right(&mut left, &mut right, Request::WatchKeys(true)), Response::Ok);
    right.kb.set_key(1, true);
    run_both(&mut left, &mut right, 50);
    let keys: Vec<_> = from_peer(&mut left)
        .into_iter()
        .filter_map(|message| match message {
            jmk_proto::DeviceMessage::Event(Event::Key { pos, pressed }) => Some((pos, pressed)),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [(4, true)]);
}

#[test]
fn what_would_stop_the_cable_is_refused_over_it() {
    let (mut left, mut right) = split_pair();
    right.kb.set_usb(false);
    run_both(&mut left, &mut right, 600);
    let request = Request::StartProbe(pins(&[2, 3]));
    assert_eq!(ask_right(&mut left, &mut right, request), Response::Error(Error::Unsupported));
    assert_eq!(ask_right(&mut left, &mut right, Request::HoldLow(Some(2))), Response::Error(Error::Unsupported));
    let request = Request::Reboot { bootloader: true };
    assert_eq!(ask_right(&mut left, &mut right, request), Response::Error(Error::Unsupported));
    assert!(!right.kb.in_bootloader());
}

#[test]
fn without_the_other_half_a_request_for_it_is_refused() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 600);
    left.kb.set_cable(false);
    run_both(&mut left, &mut right, 600);
    left.refused(for_peer(&Request::GetInfo), Error::NotConnected);
    let mut single = Rig::new(Wiring::direct(&[2]));
    single.ok(Request::SetHardware(direct(&[2])));
    single.refused(for_peer(&Request::GetInfo), Error::Unsupported);
}

#[test]
fn an_answer_that_never_comes_ends_in_an_error() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 600);
    left.ok(for_peer(&Request::GetInfo));
    // The other half goes quiet without the cable coming out.
    for _ in 0..2000 {
        left.run(1);
        right.kb.take_reports();
    }
    let answers = from_peer(&mut left);
    assert_eq!(answers, [jmk_proto::DeviceMessage::Response(Response::Error(Error::NotConnected))]);
}

// --- Trackballs ----------------------------------------------------------------

/// A trackball on four free pins, pointing at 800 CPI.
fn ball(scroll: bool) -> Pointer {
    Pointer {
        scroll,
        scroll_counts: 10,
        ..Pointer::new(PointerWiring::Pmw33xx(SensorWiring { sck: 20, mosi: 21, miso: 22, cs: 23 }))
    }
}

/// The request that gives a board these pointers.
fn pointers(list: &[Pointer]) -> Request {
    Request::SetPointers(list.iter().copied().collect())
}

/// The pointers a board holds.
fn pointers_of(rig: &mut Rig) -> Vec<Pointer> {
    match rig.kb.request(Request::GetPointers) {
        Response::Pointers(list) => list.iter().map(|status| status.pointer).collect(),
        other => panic!("expected the pointers, got {other:?}"),
    }
}

/// Mouse movement and wheel the computer got, added up.
fn mouse_total(rig: &mut Rig) -> (i32, i32, i32, i32) {
    rig.kb.take_host_events().iter().fold((0, 0, 0, 0), |sum, event| match event {
        HostEvent::Mouse { x, y, wheel, pan, .. } => {
            (sum.0 + *x as i32, sum.1 + *y as i32, sum.2 + *wheel as i32, sum.3 + *pan as i32)
        }
        _ => sum,
    })
}

#[test]
fn the_other_halfs_trackball_moves_the_pointer_of_the_typing_half() {
    let (mut left, mut right) = split_pair();
    right.ok(pointers(&[ball(false)]));
    run_both(&mut left, &mut right, 400);
    left.kb.take_host_events();
    right.kb.take_host_events();
    for _ in 0..10 {
        right.kb.move_ball(3, -2);
        run_both(&mut left, &mut right, 1);
    }
    run_both(&mut left, &mut right, 20);
    // The typing half reports all of it; the other half reports nothing.
    assert_eq!(mouse_total(&mut left), (30, -20, 0, 0));
    assert_eq!(mouse_total(&mut right), (0, 0, 0, 0));
}

/// The mouse buttons in each report the computer got.
fn mouse_buttons(rig: &mut Rig) -> Vec<u8> {
    rig.kb
        .take_host_events()
        .iter()
        .filter_map(|event| match event {
            HostEvent::Mouse { buttons, .. } => Some(*buttons),
            _ => None,
        })
        .collect()
}

#[test]
fn the_other_halfs_sensor_buttons_click_on_the_typing_half() {
    let (mut left, mut right) = split_pair();
    run_both(&mut left, &mut right, 400);
    left.kb.take_host_events();
    right.kb.take_host_events();
    right.kb.set_sensor_buttons(1);
    run_both(&mut left, &mut right, 5);
    right.kb.set_sensor_buttons(0);
    run_both(&mut left, &mut right, 5);
    assert_eq!(mouse_buttons(&mut left), [1, 0]);
    assert!(mouse_buttons(&mut right).is_empty(), "nothing is clicked twice");

    // A button held when the cable is pulled is let go.
    right.kb.set_sensor_buttons(1);
    run_both(&mut left, &mut right, 5);
    right.kb.set_cable(false);
    run_both(&mut left, &mut right, 1000);
    assert_eq!(mouse_buttons(&mut left), [1, 0]);
}

#[test]
fn a_scrolling_ball_turns_the_wheel_and_a_key_swaps_its_role() {
    let mut rig = Rig::new(Wiring::direct(&[2, 3, 4]));
    rig.ok(Request::SetHardware(direct(&[2, 3, 4])));
    rig.ok(pointers(&[ball(true)]));
    let swap = Action::Basic(Basic::Pointing(PointingKey::SwapRoles));
    rig.ok(Request::SetActions { layer: 0, pos: 0, actions: [swap].into_iter().collect() });
    rig.run(10);
    // Rolled up 25 counts at 10 a notch: two notches up, the rest kept.
    rig.kb.move_ball(0, -25);
    rig.run(5);
    assert_eq!(mouse_total(&mut rig), (0, 0, 2, 0));
    // After the swap the same ball moves the pointer.
    rig.kb.set_key(0, true);
    rig.run(5);
    rig.kb.set_key(0, false);
    rig.run(5);
    rig.kb.move_ball(0, -25);
    rig.run(5);
    assert_eq!(mouse_total(&mut rig), (0, -25, 0, 0));
}

#[test]
fn the_sensor_is_turned_and_its_pins_are_its_own() {
    let mut rig = Rig::new(Wiring::direct(&[2, 3, 4]));
    rig.ok(Request::SetHardware(direct(&[2, 3, 4])));
    // The Svalboard's sensor sits turned: its axes swap.
    rig.ok(pointers(&[Pointer { swap_xy: true, invert_y: true, ..ball(false) }]));
    rig.run(10);
    rig.kb.move_ball(4, 7);
    rig.run(5);
    assert_eq!(mouse_total(&mut rig), (7, -4, 0, 0));
    // A pin the keys use cannot be the sensor's, nor the other way round.
    let clash =
        Pointer { wiring: PointerWiring::Pmw33xx(SensorWiring { sck: 2, mosi: 21, miso: 22, cs: 23 }), ..ball(false) };
    rig.refused(pointers(&[clash]), Error::DuplicatePin(2));
    rig.refused(Request::SetHardware(direct(&[2, 3, 20])), Error::DuplicatePin(20));
    // Nonsense settings are refused.
    rig.refused(pointers(&[Pointer { cpi: 0, ..ball(false) }]), Error::OutOfRange);
    assert_eq!(pointers_of(&mut rig), [Pointer { swap_xy: true, invert_y: true, ..ball(false) }]);
}

#[test]
fn the_requests_for_one_trackball_are_retired() {
    let mut rig = Rig::new(Wiring::direct(&[2, 3, 4]));
    rig.refused(Request::GetPointing, Error::Unsupported);
    rig.refused(Request::SetPointing(PointingConfig::NONE), Error::Unsupported);
}

/// A Cirque trackpad on pins 14 and 15, turning the wheel or not.
fn pad(scroll: bool) -> Pointer {
    Pointer { scroll, scroll_counts: 10, ..Pointer::new(PointerWiring::Cirque { sda: 14, scl: 15 }) }
}

#[test]
fn a_trackpad_scrolls_while_the_trackball_beside_it_points() {
    let mut rig = Rig::new(Wiring::direct(&[2, 3, 4]));
    rig.ok(Request::SetHardware(direct(&[2, 3, 4])));
    rig.ok(pointers(&[ball(false), pad(true)]));
    rig.run(10);
    rig.kb.move_pointer(0, 5, 0);
    rig.kb.move_pointer(1, 0, -25);
    rig.run(5);
    assert_eq!(mouse_total(&mut rig), (5, 0, 2, 0));
}

#[test]
fn a_trackpads_pins_are_its_own() {
    let mut rig = Rig::new(Wiring::direct(&[2, 3, 4]));
    rig.ok(Request::SetHardware(direct(&[2, 3, 4])));
    // Two Cirques on one bus would answer at the same address.
    rig.refused(Request::SetPointers([pad(false), pad(true)].into_iter().collect()), Error::DuplicatePin(14));
    rig.ok(Request::SetPointers([pad(false)].into_iter().collect()));
    // Two buses that share only one line are wired wrong.
    let other = Pointer::new(PointerWiring::Cirque { sda: 14, scl: 17 });
    rig.refused(Request::SetPointers([pad(false), other].into_iter().collect()), Error::DuplicatePin(14));
    // The keys cannot take a trackpad's pins, nor the other way round.
    rig.refused(Request::SetHardware(direct(&[2, 3, 15])), Error::DuplicatePin(15));
    let clash = Pointer::new(PointerWiring::Cirque { sda: 2, scl: 15 });
    rig.refused(Request::SetPointers([clash].into_iter().collect()), Error::DuplicatePin(2));
    assert_eq!(pointers_of(&mut rig), [pad(false)]);
}

#[test]
fn the_other_halfs_trackpad_and_trackball_keep_their_roles_over_the_cable() {
    let (mut left, mut right) = split_pair();
    right.ok(pointers(&[ball(false), pad(true)]));
    run_both(&mut left, &mut right, 400);
    left.kb.take_host_events();
    right.kb.take_host_events();
    for _ in 0..10 {
        right.kb.move_pointer(0, 3, 0);
        right.kb.move_pointer(1, 0, -5);
        run_both(&mut left, &mut right, 1);
    }
    run_both(&mut left, &mut right, 20);
    // 30 counts across; 50 counts up at 10 a notch scroll five notches.
    assert_eq!(mouse_total(&mut left), (30, 0, 5, 0));
    assert_eq!(mouse_total(&mut right), (0, 0, 0, 0));
}

// --- The configurator scrolls for the trackball -------------------------------

/// A ball that turns the wheel, one step per 10 counts.
fn scrolling_ball() -> Request {
    pointers(&[ball(true)])
}

/// What the balls scrolled by in `Event::Scroll`s since the last call.
fn scrolled(rig: &mut Rig) -> (i32, i32) {
    rig.events().into_iter().fold((0, 0), |sum, event| match event {
        Event::Scroll { x, y } => (sum.0 + x as i32, sum.1 + y as i32),
        _ => sum,
    })
}

#[test]
fn a_scrolling_ball_turns_the_wheel_until_the_configurator_takes_over() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.ok(scrolling_ball());
    // Rolled towards the user: the wheel turns down.
    rig.kb.move_ball(0, 30);
    rig.run(2);
    assert_eq!(rig.out(), ["mouse 0 0,0 -3,0"]);

    rig.ok(Request::HostScroll(true));
    for _ in 0..10 {
        rig.kb.move_ball(3, -7);
        rig.run(1);
    }
    rig.run(10);
    assert!(rig.out().is_empty(), "the wheel stays still");
    // Every count arrives, summed into a few events.
    let events = rig.events();
    assert!((2..=4).contains(&events.len()), "{events:?}");
    let sum = events.iter().fold((0, 0), |sum, event| match event {
        Event::Scroll { x, y } => (sum.0 + *x as i32, sum.1 + *y as i32),
        other => panic!("unexpected event {other:?}"),
    });
    assert_eq!(sum, (30, -70));

    // Turned off: the wheel again.
    rig.ok(Request::HostScroll(false));
    rig.kb.move_ball(0, -10);
    rig.run(2);
    assert_eq!(rig.out(), ["mouse 0 0,0 1,0"]);
    assert_eq!(scrolled(&mut rig), (0, 0));
}

#[test]
fn the_wheel_comes_back_when_the_configurator_stops_asking() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.ok(scrolling_ball());
    rig.ok(Request::HostScroll(true));
    // Renewed in time it stays on.
    for _ in 0..4 {
        rig.run(jmk_proto::HOST_SCROLL_MS - 100);
        rig.ok(Request::HostScroll(true));
    }
    rig.kb.move_ball(0, 20);
    rig.run(10);
    assert_eq!(scrolled(&mut rig), (0, 20));
    assert!(rig.out().is_empty());
    // Not renewed: back to the wheel.
    rig.run(jmk_proto::HOST_SCROLL_MS);
    rig.kb.move_ball(0, 20);
    rig.run(2);
    assert_eq!(rig.out(), ["mouse 0 0,0 -2,0"]);
    assert_eq!(scrolled(&mut rig), (0, 0));
}

#[test]
fn the_wheel_comes_back_when_usb_goes() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.ok(scrolling_ball());
    rig.ok(Request::HostScroll(true));
    rig.run(5);
    rig.kb.set_usb(false);
    rig.run(5);
    rig.kb.set_usb(true);
    rig.kb.move_ball(0, 20);
    rig.run(2);
    assert_eq!(rig.out(), ["mouse 0 0,0 -2,0"]);
    assert_eq!(scrolled(&mut rig), (0, 0));
}

#[test]
fn the_pointer_and_wheel_keys_stay_with_the_keyboard_while_the_configurator_scrolls() {
    let mut rig = Rig::new(Wiring::direct(&[7]));
    rig.ok(Request::SetHardware(direct(&[7])));
    rig.ok(Request::SetActions {
        layer: 0,
        pos: 0,
        actions: [Action::Basic(Basic::MouseWheel(Direction::Up))].into_iter().collect(),
    });
    // This ball moves the pointer.
    rig.ok(pointers(&[ball(false)]));
    rig.ok(Request::HostScroll(true));
    rig.kb.move_ball(5, 0);
    rig.run(2);
    rig.kb.set_key(0, true);
    rig.run(10);
    rig.kb.set_key(0, false);
    rig.run(10);
    assert_eq!(rig.out(), ["mouse 0 5,0 0,0", "mouse 0 0,0 1,0"]);
    assert_eq!(scrolled(&mut rig), (0, 0));
}

#[test]
fn the_other_halfs_ball_scrolls_through_the_configurator_too() {
    let (mut left, mut right) = split_pair();
    right.kb.set_usb(false);
    right.ok(scrolling_ball());
    run_both(&mut left, &mut right, 600);
    left.ok(Request::HostScroll(true));
    right.kb.move_ball(-4, 12);
    run_both(&mut left, &mut right, 20);
    assert_eq!(scrolled(&mut left), (-4, 12));
    assert!(left.out().is_empty());
    // Only the typing half scrolls, so the other one does not take it over the cable.
    let answer = ask_right(&mut left, &mut right, Request::HostScroll(true));
    assert_eq!(answer, Response::Error(Error::Unsupported));
}
/// Two halves of three keys each with a radio, the left one on USB and the
/// right one not: the right half's keys reach the computer only through the
/// left half.
fn radio_pair(left_main: bool, right_main: bool) -> (Rig, Rig) {
    let mut left = Rig::new(Wiring::direct(&[2, 3, 4]));
    let mut right = Rig { kb: VirtualKeyboard::new(Wiring::direct(&[2, 3, 4]), [2; 8]) };
    VirtualKeyboard::connect_radio(&mut left.kb, &mut right.kb);
    right.kb.set_usb(false);
    let half = |main, offset| HardwareConfig {
        split: SplitConfig::Half { link: LinkConfig::Ble { main }, offset },
        ..direct(&[2, 3, 4])
    };
    left.ok(Request::SetHardware(half(left_main, 0)));
    right.ok(Request::SetHardware(half(right_main, 3)));
    for side in [&mut left, &mut right] {
        side.set_keys(0, &[kc::A, kc::B, kc::C, kc::D, kc::E, kc::F]);
    }
    (left, right)
}

#[test]
fn each_half_knows_both_batteries_once_they_are_measured() {
    let (mut left, mut right) = radio_pair(true, false);
    run_both(&mut left, &mut right, 600);
    let battery = |rig: &mut Rig| match rig.kb.request(Request::GetBattery) {
        Response::Battery { this, other } => (this.map(|level| level.percent), other.map(|level| level.percent)),
        reply => panic!("unexpected reply {reply:?}"),
    };
    assert_eq!(battery(&mut left), (None, None), "not measured until it is set up");
    left.kb.pins().set_battery(81);
    right.kb.pins().set_battery(64);
    for rig in [&mut left, &mut right] {
        rig.ok(Request::SetPower(PowerConfig { battery: Battery::Vddh, sleep_after_min: 15 }));
    }
    run_both(&mut left, &mut right, 600);
    assert_eq!(battery(&mut left), (Some(81), Some(64)));
    assert_eq!(battery(&mut right), (Some(64), Some(81)));
    // A half that goes away takes its level along.
    right.kb.set_cable(false);
    run_both(&mut left, &mut right, 600);
    assert_eq!(battery(&mut left), (Some(81), None));
}

#[test]
fn halves_talk_over_the_radio_once_one_of_them_is_the_main_half() {
    let (mut left, mut right) = radio_pair(false, true);
    run_both(&mut left, &mut right, 600);
    assert!(split_status(&mut left).connected && split_status(&mut right).connected);
    right.kb.set_key(0, true);
    run_both(&mut left, &mut right, 10);
    right.kb.set_key(0, false);
    run_both(&mut left, &mut right, 10);
    assert_eq!(left.out(), ["00:07", "00:"], "the main half need not hold the first keys");
}

#[test]
fn two_main_halves_do_not_talk_and_swapping_one_brings_them_together() {
    let (mut left, mut right) = radio_pair(true, true);
    run_both(&mut left, &mut right, 600);
    assert!(!split_status(&mut left).connected, "both wait for the other to answer as the second half");
    let other = HardwareConfig {
        split: SplitConfig::Half { link: LinkConfig::Ble { main: false }, offset: 3 },
        ..direct(&[2, 3, 4])
    };
    right.ok(Request::SetHardware(other));
    // A change of main half waits two seconds, so that it can be saved
    // over the link before the link goes.
    run_both(&mut left, &mut right, 1500);
    assert!(!split_status(&mut left).connected);
    run_both(&mut left, &mut right, 1100);
    assert!(split_status(&mut left).connected);
}

#[test]
fn swapping_the_main_half_over_the_link_saves_both_halves() {
    let (mut left, mut right) = radio_pair(true, false);
    run_both(&mut left, &mut right, 600);
    assert!(split_status(&mut left).connected);
    let role = |main| HardwareConfig {
        split: SplitConfig::Half { link: LinkConfig::Ble { main }, offset: 3 },
        ..direct(&[2, 3, 4])
    };
    // The right half is reached only through the left one, as the app does
    // it: change it, save it, then the left half.
    for request in [Request::SetHardware(role(true)), Request::Save] {
        let reply = ask_right(&mut left, &mut right, request);
        assert_eq!(reply, Response::Ok);
    }
    left.ok(Request::SetHardware(HardwareConfig {
        split: SplitConfig::Half { link: LinkConfig::Ble { main: false }, offset: 0 },
        ..direct(&[2, 3, 4])
    }));
    left.ok(Request::Save);
    run_both(&mut left, &mut right, 3000);
    assert!(split_status(&mut left).connected, "linked again with the right half as the main one");
    right.kb.reboot();
    assert_eq!(right.kb.request(Request::GetHardware), Response::Hardware(role(true)), "the right half kept it");
}
