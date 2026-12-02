// The wire types of crates/jmk-proto as they appear in JSON. The Rust side
// (compiled to WebAssembly) does the binary encoding, so this file only has
// to match serde's JSON shape: unit variants are strings, other variants are
// objects with one key.

export type Pin = number

export type Basic =
  | 'None'
  | { Key: number }
  | { Mods: number }
  | { ModKey: { mods: number; key: number } }
  | { Consumer: number }
  | { MomentaryLayer: number }
  | { ToggleLayer: number }
  | { ToLayer: number }
  | { OneShotMods: number }
  | { Macro: number }
  | { Custom: number }
  /** Mouse buttons, one bit each: left, right, middle, back, forward. */
  | { MouseButtons: number }
  /** Moves the cursor while held. */
  | { MouseMove: Direction }
  /** Turns the wheel while held. */
  | { MouseWheel: Direction }
  /** Changes what the trackballs do. */
  | { Pointing: PointingKey }
  | { Wireless: Wireless }

export type Direction = 'Up' | 'Down' | 'Left' | 'Right'
/**
 * Trackball keys: swap the balls' roles, scroll with every ball while held,
 * slow the pointer while held, switch scrolling between one axis and free,
 * and step the pointer faster or slower.
 */
export type PointingKey = 'SwapRoles' | 'Scroll' | 'Slow' | 'AxisLock' | 'Faster' | 'Slower'

/** Bluetooth profiles and the choice between USB and Bluetooth (crates/jmk-core, `Wireless`). */
export type Wireless =
  | { Profile: number }
  | 'NextProfile'
  | 'PreviousProfile'
  | 'ForgetProfile'
  | 'PreferUsb'
  | 'PreferBluetooth'
  | 'ToggleOutput'

export type Action = 'Transparent' | { Basic: Basic } | { HoldTap: { hold: Basic; tap: Basic; profile: number } }

export type HoldTapFlavor = 'TapPreferred' | 'Balanced' | 'HoldPreferred'
export interface HoldTapProfile {
  flavor: HoldTapFlavor
  tapping_term_ms: number
  require_prior_idle_ms: number
}

export interface Combo {
  keys: number[]
  action: Action
  timeout_ms: number
  /** One bit per layer the combo works on. Left out: on every layer. */
  layers?: number
  /** The keys are pressed one after the other in this order. Left out: together. */
  sequence?: boolean
}

/** How the keyboard holds what a combo has besides keys, action and time. */
export interface ComboOptions {
  layers: number
  sequence: boolean
}

export type MacroStep = { Tap: number } | { Press: number } | { Release: number } | { DelayMs: number }

/** `Both`: two switches per crossing, their diodes pointing opposite ways (a duplex matrix). */
export type DiodeDirection = 'Col2Row' | 'Row2Col' | 'Both'
export type MatrixConfig =
  | 'None'
  | { Direct: { pins: Pin[]; active_high: boolean } }
  | { Matrix: { rows: Pin[]; cols: Pin[]; diodes: DiodeDirection } }

export interface EncoderConfig {
  a: Pin
  b: Pin
  steps_per_detent: number
}

/**
 * `Wire` is a cable with one data wire, on which the halves take turns.
 * `Ble` is no cable: the halves talk by Bluetooth, and the `main` one is
 * the half computers connect to over Bluetooth.
 */
export type LinkConfig = { Uart: { tx: Pin; rx: Pin } } | { Ble: { main: boolean } } | { Wire: { pin: Pin } }
/** `offset` is where this half's positions start in the keymap: 0 for the first half. */
export type SplitConfig = 'None' | { Half: { link: LinkConfig; offset: number } }

export interface HardwareConfig {
  matrix: MatrixConfig
  /**
   * Further groups of switches on a board that mixes wiring styles; their
   * positions follow the first group's. The keyboard keeps them apart from
   * the rest (see client.ts), so firmware from before them still reads.
   */
  more?: MatrixConfig[]
  /**
   * Positions the keyboard does not report: the second reading of a key
   * without a diode in a matrix read in both directions. Counted like the
   * board's own switches, and kept apart like `more`.
   */
  doubles?: number[]
  /** How the switches are read; kept apart by the keyboard like `more`. Missing means the usual. */
  scan?: ScanConfig
  reserved_pins: Pin[]
  debounce_ms: number
  encoders: EncoderConfig[]
  split: SplitConfig
}

/**
 * `inverted`: this board's own switch positions (from 0 on each half) that
 * read closed at rest and open while pressed, ascending. `settle_us`: wait
 * after each matrix line changes, 0 for the usual. `drive_idle_high`: hold
 * the lines not being read high, for rows that switch power to sensors.
 */
export interface ScanConfig {
  inverted: number[]
  settle_us: number
  drive_idle_high: boolean
}
export const NO_SCAN: ScanConfig = { inverted: [], settle_us: 0, drive_idle_high: false }
/** The longest settle time the firmware accepts. */
export const MAX_SETTLE_US = 200

/**
 * Where a board's battery voltage is read (crates/jmk-proto, `Battery`).
 * `Divider`: through a voltage divider on an analog pin; `ratio_permille`
 * is the battery's voltage over the pin's, times 1000; `enable_low` is
 * pulled low while measuring.
 */
export type Battery = 'None' | 'Vddh' | { Divider: { pin: Pin; ratio_permille: number; enable_low: Pin | null } }
/** How the battery is measured, and the minutes without a key before the board sleeps (0: never). */
export interface PowerConfig {
  battery: Battery
  sleep_after_min: number
}
/** A battery as last measured; `usb_power`: USB supplies power, so it charges. */
export interface BatteryLevel {
  percent: number
  millivolts: number
  usb_power: boolean
}
/** A device that answered on I2C, by its 7-bit address (0x2A a Cirque Pinnacle, 0x74 an Azoteq IQS5xx), and its pins. */
export interface FoundSensor {
  address: number
  sda: Pin
  scl: Pin
}
/** This board's battery and, for a split, the other half's while connected; null where not measured. */
export interface Batteries {
  this: BatteryLevel | null
  other: BatteryLevel | null
}
export const DEFAULT_POWER: PowerConfig = { battery: 'None', sleep_after_min: 15 }
/** The nRF52840's analog pins, AIN0 to AIN7. */
export const ANALOG_PINS: Pin[] = [2, 3, 4, 5, 28, 29, 30, 31]

export type ColorOrder = 'Grb' | 'Rgb'
export type Effect = 'Off' | 'Solid' | 'Breathing' | 'Rainbow' | 'Reactive' | 'Ripple'

/** `key` is the position the light sits under, or 255 for underglow. x and y are 0..255 across the keyboard's longer side. */
export interface Led {
  key: number
  x: number
  y: number
}
export const UNDERGLOW = 255

/** Colour as hue, saturation and brightness, each 0..255. */
export interface LightZone {
  effect: Effect
  hue: number
  sat: number
  val: number
  speed: number
}

/** Steps a `LightingPattern` has at most. */
export const MAX_PATTERN_STEPS = 16

/**
 * A picture over the lights for a while, such as a notification: the pattern
 * of a blink(1) light. Each step fades its lights into its colour over
 * `fade_ms`, then the next starts after `ms`. Not part of the configuration:
 * never saved, and both halves of a split show it.
 */
export interface LightingPattern {
  /** 0 plays it until it is ended. */
  repeats: number
  fade_ms: number
  /** At least one, lasting more than 0 ms together. */
  steps: LightingPatternStep[]
}

export interface LightingPatternStep {
  /** Red, green, blue. */
  color: [number, number, number]
  ms: number
  zone: LightingPatternZone
}

/** blink(1)'s LED 0, 1 and 2. */
export type LightingPatternZone = 'All' | 'Keys' | 'Underglow'

export interface LightingConfig {
  pin: Pin | null
  order: ColorOrder
  /** Every colour is scaled by this over 255. */
  limit: number
  leds: Led[]
  keys: LightZone
  underglow: LightZone
}

/** A state of the keyboard that a light can show. */
/** `TopLayer`: a layer above the base is on (or the base has a colour); the light takes that layer's colour. */
export type Shows = 'CapsLock' | 'NumLock' | 'ScrollLock' | { Layer: number } | 'TopLayer'

/**
 * While its state is on, light `led` of the chain has this colour instead of its effect. `led` 255 is the plain light.
 * Of several for one light the last one that is on decides. `level` is its brightness (255 if left out); the keyboard
 * keeps it apart, see `KeyboardClient.setIndicators`.
 */
export interface Indicator {
  led: number
  shows: Shows
  hue: number
  sat: number
  level?: number
}
export const PLAIN_LIGHT = 255

export interface Indicators {
  /** A plain light on a pin of its own, like the one on most controller boards. */
  pin: Pin | null
  /** It lights when the pin is low. */
  active_low: boolean
  list: Indicator[]
}

/** A rectangle in hundredths of a key unit. */
export interface KeyRect {
  x: number
  y: number
  w: number
  h: number
}

/** Hundredths of a key unit; rotation in tenths of a degree. w = 0 marks a position without a key. */
export interface KeyGeometry extends KeyRect {
  r: number
  /**
   * A second rectangle for a key made of two, like an ISO Enter (`x2`, `y2`,
   * `w2`, `h2` in keyboard-layout-editor). Its `x` and `y` count from the
   * key's top-left corner; the key's rotation turns both around the first
   * rectangle's centre. The keyboard keeps these apart, as `KeyPart`s.
   */
  second?: KeyRect
}

/** A key's second rectangle the way the keyboard keeps it: `key` is its index in the layout. */
export interface KeyPart extends KeyRect {
  key: number
}

export interface Meta {
  name: string
  controller: string
}

export type Mcu = 'Rp2040' | 'Rp2350' | 'Nrf52840' | 'Simulated'

export interface Info {
  protocol: number
  firmware: [number, number, number]
  mcu: Mcu
  usable_pins: number
  max_keys: number
  max_layers: number
  uid: number[]
}

export interface SplitStatus {
  connected: boolean
  remote_positions: number
  /** This half is the one typing right now. */
  leading: boolean
  /** How this half's keymap compares with the other half's, while connected. */
  sync: SplitSync
  /** The other half's chip; all zeros until it has said. */
  peer_uid: number[]
  /** How often the keymap was saved with a change in it. */
  revision: number
  peer_revision: number
  /** Equal on two halves exactly when they hold the same keymap. */
  digest: number
  /** `digest` when the halves last agreed, if they ever did. */
  base: number | null
}

/**
 * Behind: this half is fetching the other's newer keymap. Ahead: the other
 * half is fetching this one's. Conflict: both changed while apart.
 */
export type SplitSync = 'Unknown' | 'Same' | 'Behind' | 'Ahead' | 'Conflict'

/** The four pins of a trackball's sensor. */
export interface SensorWiring {
  sck: Pin
  mosi: Pin
  miso: Pin
  cs: Pin
}
export type SensorModel = 'Pmw3360' | 'Pmw3389'
/** One trackball, as keyboard files from before the list of pointers have it (see pointers.ts). */
export interface PointingConfig {
  /** null for a board without one. */
  sensor: SensorWiring | null
  cpi: number
  swap_xy: boolean
  invert_x: boolean
  invert_y: boolean
  /** The ball turns the wheel instead of moving the pointer. */
  scroll: boolean
  /** Sensor counts per step of the wheel. */
  scroll_counts: number
}
/** What a pointing device is and how it is wired. I2C devices on the same two pins share them. */
export type PointerWiring = { Pmw33xx: SensorWiring } | { Cirque: { sda: Pin; scl: Pin } }
/** A trackball or trackpad on one board (one half of a split); the settings are those of a trackball. */
export interface Pointer {
  wiring: PointerWiring
  /** A trackball's counts per inch; a trackpad has its own. */
  cpi: number
  swap_xy: boolean
  invert_x: boolean
  invert_y: boolean
  scroll: boolean
  scroll_counts: number
}
export interface PointerStatus {
  pointer: Pointer
  /** It answers on its pins. */
  found: boolean
}

export type Contact = { Ground: Pin } | { Supply: Pin } | { Link: { driven: Pin; sensed: Pin } }

export type Request =
  | 'GetInfo'
  | { Reboot: { bootloader: boolean } }
  | 'GetHardware'
  | { SetHardware: HardwareConfig }
  | 'GetLayerCount'
  | { SetLayerCount: number }
  | { GetActions: { layer: number; pos: number } }
  | { SetActions: { layer: number; pos: number; actions: Action[] } }
  | 'GetHoldTapProfiles'
  | { SetHoldTapProfile: { index: number; profile: HoldTapProfile } }
  | 'GetCombos'
  | { SetCombos: Combo[] }
  | { GetMacro: { index: number; start: number } }
  | { SetMacro: { index: number; start: number; steps: MacroStep[] } }
  | 'GetMeta'
  | { SetMeta: Meta }
  | { GetLayout: { start: number } }
  | { SetLayout: { start: number; keys: KeyGeometry[] } }
  | 'GetSplitStatus'
  | 'Save'
  | 'FactoryReset'
  | { WatchKeys: boolean }
  | { StartProbe: Pin[] }
  | 'StopProbe'
  /** Hold a pin low for another board to find, or let go with null. */
  | { HoldLow: Pin | null }
  | 'GetLighting'
  | { SetLighting: LightingConfig }
  /** Light one light alone to find it, or null for the normal effects. */
  | { IdentifyLed: number | null }
  | 'GetLayerColors'
  /** A colour number per layer (see layers.ts); 0 for none chosen. */
  | { SetLayerColors: number[] }
  | { GetMacroName: { index: number } }
  | { SetMacroName: { index: number; name: string } }
  | 'GetLetterRows'
  | { SetLetterRows: number[][] }
  | 'GetMoreWiring'
  | { SetMoreWiring: MatrixConfig[] }
  | 'GetComboOptions'
  | { SetComboOptions: ComboOptions[] }
  | 'GetDoubles'
  | { SetDoubles: number[] }
  | 'GetLayersWith'
  /** Per layer: the layers, one bit each, that turn it on while all of them are on. */
  | { SetLayersWith: number[] }
  | 'GetIndicators'
  | { SetIndicators: Indicators }
  | 'GetIndicatorLevels'
  | { SetIndicatorLevels: number[] }
  | { ResolveSplit: { keep_this: boolean } }
  | { SplitAgreed: { digest: number; revision: number } }
  | 'GetScan'
  | { SetScan: ScanConfig }
  | 'GetPower'
  | 'GetBattery'
  | { SetPower: PowerConfig }
  | 'GetLightPower'
  /** The pin that switches the light chain's power on (driven high), as on the Glove80. */
  | { SetLightPower: Pin | null }
  /** I2C devices, such as touchpads, on the pins not in use or reserved. */
  | 'FindSensors'
  | 'GetPointers'
  /** Up to four per board. */
  | { SetPointers: Pointer[] }
  /** From protocol 28: into memory on both halves, not saved; nothing plays yet. */
  | { LoadLightingPattern: LightingPattern }
  /** Play the pattern loaded, from its start, on both halves together. */
  | 'PlayLightingPattern'
  | 'StopLightingPattern'
  /** A request for the other half of a split, in the bytes it takes over USB; its answer comes as a `Peer` event. */
  | { Peer: number[] }
  /** The app scrolls for the trackball while this is renewed (see HOST_SCROLL_MS), or stops with false. */
  | { HostScroll: boolean }
  | 'GetKeyParts'
  /** By ascending key; every key must be in the layout. Send after `SetLayout`, which drops the parts of the keys it replaces. */
  | { SetKeyParts: KeyPart[] }
  /** Send the firmware's log as `Log` events: the messages it still keeps, then new ones. */
  | { WatchLog: boolean }

export type DeviceError =
  | 'Malformed'
  | 'OutOfRange'
  | { UnusablePin: Pin }
  | { ReservedPin: Pin }
  | { DuplicatePin: Pin }
  | 'TooManyKeys'
  | 'Full'
  | 'Unsupported'
  | 'Storage'
  | 'NotConnected'

export type Response =
  | 'Ok'
  | { Error: DeviceError }
  | { Info: Info }
  | { Hardware: HardwareConfig }
  | { LayerCount: number }
  | { Actions: Action[] }
  | { HoldTapProfiles: HoldTapProfile[] }
  | { Combos: Combo[] }
  | { Macro: { total: number; steps: MacroStep[] } }
  | { Meta: Meta }
  | { Layout: { total: number; keys: KeyGeometry[] } }
  | { SplitStatus: SplitStatus }
  | { Lighting: LightingConfig }
  | { LayerColors: number[] }
  | { MacroName: string }
  | { LetterRows: number[][] }
  | { MoreWiring: MatrixConfig[] }
  | { ComboOptions: ComboOptions[] }
  | { Doubles: number[] }
  | { Indicators: Indicators }
  | { IndicatorLevels: number[] }
  | { LayersWith: number[] }
  | { Scan: ScanConfig }
  | { KeyParts: KeyPart[] }
  | { Power: PowerConfig }
  | { Battery: Batteries }
  | { LightPower: Pin | null }
  | { Sensors: FoundSensor[] }
  | { Pointers: PointerStatus[] }

export type DeviceEvent =
  | { Key: { pos: number; pressed: boolean } }
  | { Probe: Contact[] }
  /** The pressed key at `pos` took its action from `layer`. */
  | { Resolved: { pos: number; layer: number } }
  /** Bitmask of the layers now active. */
  | { Layers: number }
  /** A message from the other half of a split, in the bytes it would send over USB. */
  | { Peer: number[] }
  /** While the app scrolls for the trackball: what it would have turned the wheel by, in sensor counts, right and down positive. */
  | { Scroll: { x: number; y: number } }
  /** A firmware log message; `seq` counts up by one per message, so a gap shows how many were lost. */
  | { Log: { seq: number; level: LogLevel; text: string } }

export type LogLevel = 'Error' | 'Warn' | 'Info' | 'Debug' | 'Trace'
export type DeviceMessage = { Response: Response } | { Event: DeviceEvent }

/** What a virtual keyboard's computer would receive. */
export type HostEvent =
  | { Keyboard: { mods: number; keys: number[] } }
  | { Consumer: number }
  | { Mouse: { buttons: number; x: number; y: number; wheel: number; pan: number } }

/** `Sensor`: a light-beam key powered unless `power` is driven high, its comparator driving `out` low while closed. */
export type Wire =
  | { Ground: Pin }
  | { Supply: Pin }
  | { Plain: [Pin, Pin] }
  | { Diode: { anode: Pin; cathode: Pin } }
  | { Sensor: { power: Pin; out: Pin } }
export interface Wiring {
  switches: Wire[]
  encoders: [Pin, Pin][]
}

/** How long one `HostScroll` request lasts on the keyboard, in milliseconds. */
export const HOST_SCROLL_MS = 1500

export const LIMITS = {
  actionsPerChunk: 16,
  macroStepsPerChunk: 32,
  layoutKeysPerChunk: 16,
  /** Keys that can have a second rectangle. */
  keyParts: 16,
  macros: 16,
  macroSteps: 512,
  combos: 16,
  comboKeys: 8,
  /** What firmware before combo options could hold. */
  comboKeysBefore: 4,
  holdTapProfiles: 4,
  encoders: 4,
  /** Groups of switches besides the first. */
  moreWiring: 7,
  /** Positions that read a key a second time. */
  doubles: 16,
  nameLength: 32,
  macroNameLength: 16,
  leds: 120,
  indicators: 16,
}

export function describeError(error: DeviceError): string {
  if (typeof error === 'string') {
    return {
      Malformed: 'The keyboard could not read the request. The app and firmware versions may not match.',
      OutOfRange: 'A value was outside what the keyboard supports.',
      TooManyKeys: 'That is more keys than the firmware supports.',
      Full: 'The keyboard has no room left for this.',
      Unsupported: 'This chip cannot do that with these pins.',
      Storage: 'Saving to the keyboard failed.',
      NotConnected: 'The other half does not answer over the cable.',
    }[error]
  }
  if ('UnusablePin' in error) return `Pin ${error.UnusablePin} cannot be used on this chip.`
  if ('ReservedPin' in error) return `Pin ${error.ReservedPin} is marked as reserved.`
  return `Pin ${error.DuplicatePin} is used twice.`
}
