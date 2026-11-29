// A connected keyboard and everything the app knows about it. Edits go to
// the keyboard at once (so they can be tried immediately) and are written
// to its flash when the user saves.

import { markRaw, reactive, type Raw } from 'vue'
import type { AddPlan } from './addkey'
import { BOARDS, type Board } from './boards'
import { COMBO_OPTIONS_PROTOCOL, KeyboardClient, LIGHT_POWER_PROTOCOL, POINTING_PROTOCOL, RADIO_PROTOCOL, WIRELESS_PROTOCOL } from './client'
import type { DemoHalf } from './demos'
import { localPositions, partPins, wiringParts } from './definition'
import type { Definition, Keymap } from './definition'
import { DEFINITION_SCHEMA } from './definition'
import type {
  LinkConfig,
  Action,
  Combo,
  HardwareConfig,
  HoldTapProfile,
  HostEvent,
  Info,
  Pin,
  KeyGeometry,
  Indicators,
  LightingConfig,
  MacroStep,
  Meta,
  PointingConfig,
  PointingStatus,
  PowerConfig,
  Batteries,
  SplitStatus,
} from './protocol'
import { DEFAULT_POWER, LIMITS } from './protocol'
import { bounds, gridLayout, hasKey, NO_KEY, UNIT } from './layout'
import type { Transport } from './transport'
import { VirtualTransport } from './transport'

export interface Session {
  id: string
  client: Raw<KeyboardClient>
  transport: Raw<Transport>
  /** The clickable picture of a virtual keyboard. */
  demo?: DemoHalf
  info: Info
  hardware: HardwareConfig
  meta: Meta
  layout: KeyGeometry[]
  layers: Action[][]
  /** A colour number per layer; 0 where none was chosen. */
  layerColors: number[]
  /** Per layer: the layers, one bit each, that turn it on while all of them are on; 0 for none. */
  layersWith: number[]
  profiles: HoldTapProfile[]
  combos: Combo[]
  macros: MacroStep[][]
  /** What the user calls each macro; empty for one without a name. */
  macroNames: string[]
  /** The key positions of the top, home and bottom row of letters; empty rows when never told. */
  letterRows: number[][]
  split: SplitStatus
  lighting: LightingConfig
  /** Lights that show caps lock or a layer. */
  indicators: Indicators
  /** This board's trackball; null on firmware from before trackballs. */
  pointing: PointingStatus | null
  /** How the battery is measured and when the board sleeps; on boards with a radio. */
  power: PowerConfig
  /** The pin that switches the light chain's power; null for none, or on firmware from before it. */
  lightPower: Pin | null
  /** The batteries as last asked for; on boards with a radio. */
  batteries?: Batteries
  /** The light pin the firmware started with; before protocol 9 a change needs a restart. */
  bootLightPin: Pin | null
  /** A virtual keyboard's lights as they shine right now, in chain order. */
  lights: number[][]
  /** Positions currently held down, as reported by the keyboard. */
  pressed: Set<number>
  /**
   * The firmware reports which layers are active and which layer each press
   * used. False on firmware from before it did; then only `pressed` is known.
   */
  layerAware: boolean
  /** Bitmask of the layers active on the keyboard right now. */
  activeLayers: number
  /** For held keys the keyboard has acted on: the layer the action came from. */
  usedLayer: Map<number, number>
  /** The cable pins found for this half by looking for the wires (see cable.ts). */
  cable?: { tx: Pin; rx: Pin }
  /** The halves are to talk by Bluetooth, as chosen in this setup; and whether this one is the main half. */
  radio?: { main: boolean }
  /** The cable setting the firmware started with; before protocol 9 a change needs a restart. */
  bootLink: string
  /** When the keyboard last reported a key going down or up (performance.now()). */
  lastKeyAt: number
  /** The other half changed this half's keymap; read it again before showing it. */
  stale?: boolean
  /** Changes not yet written to the keyboard's flash. */
  unsaved: boolean
  /** Counts the changes made from this app, so a save can tell whether more came in while it ran. */
  edits: number
  /** What a virtual keyboard typed, newest last. */
  typed: HostEvent[]
  closed: boolean
  /** The setup wizard is showing for this keyboard. */
  setup: boolean
  /** It was told to restart or update; it will drop off and come back. */
  restarting?: boolean
}

let counter = 0

const hostListeners = new Set<(session: Session, event: HostEvent, at: number) => void>()
/**
 * Hear what the virtual keyboards type the moment it arrives (`at`, on the
 * clock of performance.now()), which `typed` alone does not keep. Returns how to stop hearing.
 */
export function onHostEvent(listener: (session: Session, event: HostEvent, at: number) => void): () => void {
  hostListeners.add(listener)
  return () => void hostListeners.delete(listener)
}

/** What a change means for the list of steps that can be undone: one more step, or a fresh start. */
export type ChangeKind = 'edit' | 'reset'
const listeners: ((session: Session, kind: ChangeKind) => void)[] = []
/** Hear of every change the app makes to a keyboard. */
export const onChange = (listener: (session: Session, kind: ChangeKind) => void) => void listeners.push(listener)

/**
 * Note that the keyboard now holds something its flash does not. A change
 * that cannot be taken back step by step (new wiring, a keymap read from
 * elsewhere) starts the list of undo steps afresh.
 */
export function touch(session: Session, kind: ChangeKind = 'edit'): void {
  session.unsaved = true
  session.edits++
  for (const listener of listeners) listener(session, kind)
}

/** Protocol version from which the firmware runs RGB lights. */
export const LIGHTING_PROTOCOL = 3
export const canLight = (session: Session) => session.info.protocol >= LIGHTING_PROTOCOL

export function noLighting(): LightingConfig {
  const off = { effect: 'Off' as const, hue: 0, sat: 0, val: 0, speed: 0 }
  return { pin: null, order: 'Grb', limit: 80, leds: [], keys: { ...off }, underglow: { ...off } }
}

/** Protocol version from which the firmware remembers a colour per layer. */
export const LAYER_COLOR_PROTOCOL = 4
export const canColorLayers = (session: Session) => session.info.protocol >= LAYER_COLOR_PROTOCOL

// Settings that are replaced as a whole (the lights, the combos, a macro)
// change in the app at once, so the next click builds on this one, and go to
// the keyboard one after the other. Of several waiting only the newest is sent.
const outboxes = new WeakMap<Session, Map<string, { busy: boolean; next?: () => Promise<void> }>>()

async function sendNewest(session: Session, what: string, send: () => Promise<void>): Promise<void> {
  touch(session)
  const boxes = outboxes.get(session) ?? new Map<string, { busy: boolean; next?: () => Promise<void> }>()
  outboxes.set(session, boxes)
  const box = boxes.get(what) ?? { busy: false }
  boxes.set(what, box)
  if (box.busy) {
    box.next = send
    return
  }
  box.busy = true
  try {
    for (let now: (() => Promise<void>) | undefined = send; now; ) {
      await now()
      now = box.next
      box.next = undefined
    }
  } catch (error) {
    box.next = undefined
    box.busy = false
    // The keyboard refused: show what it really has.
    await refresh(session).catch(() => {})
    throw error
  } finally {
    box.busy = false
  }
}

/** Change the lights. Shows at once, a changed data pin too (see `followsPins`). */
export function setLighting(session: Session, lighting: LightingConfig): Promise<void> {
  session.lighting = lighting
  return sendNewest(session, 'lighting', () => session.client.setLighting(lighting))
}

/** Protocol version from which a layer can be on while others are. */
export const LAYERS_WITH_PROTOCOL = 14
export const canJoinLayers = (session: Session) => session.info.protocol >= LAYERS_WITH_PROTOCOL

/** Say which layers, one bit each, turn `layer` on while all of them are on; 0 for none. */
export function setLayerWith(session: Session, layer: number, mask: number): Promise<void> {
  const masks = session.layers.map((_, index) => (index === layer ? mask : (session.layersWith[index] ?? 0)))
  session.layersWith = masks
  return sendNewest(session, 'layersWith', () => session.client.setLayersWith(masks))
}

/** Protocol version from which a light can show caps lock or a layer. */
export const INDICATOR_PROTOCOL = 13
export const canIndicate = (session: Session) => session.info.protocol >= INDICATOR_PROTOCOL

export function setIndicators(session: Session, indicators: Indicators): Promise<void> {
  session.indicators = indicators
  return sendNewest(session, 'indicators', () => session.client.setIndicators(indicators))
}

/** How the battery is measured and when the board sleeps. Takes effect at once; saved with the rest. */
export function setLightPower(session: Session, pin: Pin | null): Promise<void> {
  session.lightPower = pin
  return sendNewest(session, 'lightPower', () => session.client.setLightPower(pin))
}

/** Firmware with the ripple effect and a pin that switches the lights' power. */
export const canPowerLights = (session: Session) => session.info.protocol >= LIGHT_POWER_PROTOCOL

export function setPower(session: Session, power: PowerConfig): Promise<void> {
  session.power = power
  return sendNewest(session, 'power', () => session.client.setPower(power))
}

/** Give a layer a colour number (see layers.ts). Firmware from before layer colours keeps it only until the app closes. */
export function setLayerColor(session: Session, layer: number, color: number): Promise<void> {
  const colors = [...Array(session.layers.length).keys()].map((index) => (index === layer ? color : (session.layerColors[index] ?? 0)))
  session.layerColors = colors
  if (!canColorLayers(session)) return Promise.resolve()
  return sendNewest(session, 'layerColors', () => session.client.setLayerColors(colors))
}

/** Protocol version from which the halves of a split keep their keymaps the same over their cable. */
export const SPLIT_PROTOCOL = 6
/** Macros have had names since this protocol version. */
export const MACRO_NAME_PROTOCOL = 7
export const canNameMacros = (session: Session) => session.info.protocol >= MACRO_NAME_PROTOCOL
/** The keyboard has remembered where the letters are since this protocol version. */
export const LETTER_ROWS_PROTOCOL = 8
export const canKeepLetterRows = (session: Session) => session.info.protocol >= LETTER_ROWS_PROTOCOL
/** Three rows of at most ten positions each, as the keyboard stores them. */
const fitRows = (rows: number[][] | undefined): number[][] => [0, 1, 2].map((row) => (rows?.[row] ?? []).filter((pos) => pos >= 0 && pos < 255).slice(0, 10))
/** Remember where the letters are. Older firmware forgets it when the app closes. */
export function setLetterRows(session: Session, rows: number[][]): Promise<void> {
  session.letterRows = fitRows(rows)
  if (!canKeepLetterRows(session)) return Promise.resolve()
  return sendNewest(session, 'letterRows', () => session.client.setLetterRows(session.letterRows))
}
/** Bytes, not letters: the keyboard stores UTF-8. */
function fitName(name: string): string {
  let fitted = name.trim()
  while (new TextEncoder().encode(fitted).length > LIMITS.macroNameLength) fitted = fitted.slice(0, -1)
  return fitted
}
/** What to call a macro: its name, or its number while it has none. */
export const macroLabel = (session: Session, index: number) => session.macroNames[index] || `Macro ${index + 1}`

const NO_SPLIT: SplitStatus = { connected: false, remote_positions: 0, leading: true,
  sync: 'Unknown',
  peer_uid: [0, 0, 0, 0, 0, 0, 0, 0],
  revision: 0,
  peer_revision: 0,
  digest: 0,
  base: null,
}

/**
 * The cable pins a half is set up with. A cable with a single data wire
 * sends and receives on the same pin.
 */
export function linkPins(hardware: HardwareConfig): { tx: Pin; rx: Pin } | undefined {
  const split = hardware.split
  if (split === 'None' || 'Ble' in split.Half.link) return undefined
  if ('Wire' in split.Half.link) return { tx: split.Half.link.Wire.pin, rx: split.Half.link.Wire.pin }
  return split.Half.link.Uart
}

/**
 * Pins this board already uses, as the keyboard checks them: reserved pins,
 * keys, knobs, the cable, the lights, the plain light, the battery and the
 * trackball's sensor. A new part goes on a pin outside this set.
 */
export function pinsInUse(session: Pick<Session, 'hardware' | 'lighting' | 'indicators' | 'power' | 'pointing'>): Set<Pin> {
  const { hardware, lighting, indicators, power, pointing } = session
  const used = new Set<Pin>(hardware.reserved_pins)
  wiringParts(hardware).flatMap(partPins).forEach((pin) => used.add(pin))
  hardware.encoders.forEach((encoder) => [encoder.a, encoder.b].forEach((pin) => used.add(pin)))
  const link = linkPins(hardware)
  if (link) [link.tx, link.rx].forEach((pin) => used.add(pin))
  if (lighting.pin !== null) used.add(lighting.pin)
  if (indicators.pin !== null) used.add(indicators.pin)
  if (typeof power.battery === 'object') {
    const { pin, enable_low } = power.battery.Divider
    used.add(pin)
    if (enable_low !== null) used.add(enable_low)
  }
  const sensor = pointing?.config.sensor
  if (sensor) Object.values(sensor).forEach((pin) => used.add(pin))
  return used
}

/**
 * `reserved` with the pins of the board's own parts added (its LED, power
 * switches), so the firmware never touches them, for example when it looks
 * for touchpads. Pins in `inUse` are left out: the keyboard refuses a
 * reserved pin that is in use.
 */
export function reserveBoardPins(reserved: Pin[], board: Board, inUse: Set<Pin>): Pin[] {
  const own = board.internal.map((part) => part.pin).filter((pin) => !inUse.has(pin) && !reserved.includes(pin))
  return [...reserved, ...own]
}

/**
 * A keyboard set up before the app reserved the board's own pins gets them
 * now. Not counted as a change to save: it only adds what the setup would
 * have, and is written with the next save, or done again the next time.
 */
async function reserveOwnPins(session: Session): Promise<void> {
  const board = BOARDS.find((each) => each.id === session.meta.controller)
  if (!board) return
  const reserved_pins = reserveBoardPins(session.hardware.reserved_pins, board, pinsInUse(session))
  if (reserved_pins.length === session.hardware.reserved_pins.length) return
  const hardware = { ...session.hardware, reserved_pins }
  try {
    await session.client.setHardware(hardware)
    session.hardware = hardware
  } catch {
    // Refused: the keyboard stays as it was, and so does the search.
  }
}

/** A half set up to talk to the other one by Bluetooth: whether it is the main half. */
export function radioLink(hardware: HardwareConfig): { main: boolean } | undefined {
  const split = hardware.split
  return split !== 'None' && 'Ble' in split.Half.link ? split.Half.link.Ble : undefined
}

/** The board can talk to another half by Bluetooth: an nRF52840, or a virtual board with a radio. */
export const hasRadio = (session: Session) =>
  session.info.protocol >= RADIO_PROTOCOL && (session.info.mcu === 'Nrf52840' || !!session.demo?.radio)

/** The board has a radio and firmware with keys for Bluetooth profiles. */
export const hasWirelessKeys = (session: Session) => hasRadio(session) && session.info.protocol >= WIRELESS_PROTOCOL

/**
 * Make the other half of a Bluetooth split the main one, the half computers
 * connect to, and save both. `near` is the half on USB; `far` may be
 * reached through it. The far half goes first: changing which half is main
 * ends the link, and the firmware waits a moment before it does, so that
 * the far half can still be saved over it.
 */
export async function swapMainHalf(near: Session, far: Session): Promise<void> {
  const nearRole = radioLink(near.hardware)
  const farRole = radioLink(far.hardware)
  if (!nearRole || !farRole || nearRole.main === farRole.main) throw new Error('These are not the two halves of a Bluetooth split.')
  for (const half of [far, near]) {
    const split = half.hardware.split as { Half: { link: LinkConfig; offset: number } }
    await setHardware(half, { ...half.hardware, split: { Half: { ...split.Half, link: { Ble: { main: !radioLink(half.hardware)!.main } } } } })
    await save(half)
  }
}

/** The link setting for cable pins, as [`linkPins`] gives them. */
export const linkFor = (pins: { tx: Pin; rx: Pin }): LinkConfig => (pins.tx === pins.rx ? { Wire: { pin: pins.tx } } : { Uart: pins })

/** From this protocol on a combo can be a sequence, be limited to layers and have up to eight keys. */
export const canTuneCombos = (session: Session) => session.info.protocol >= COMBO_OPTIONS_PROTOCOL
/** From this protocol on a cable with a single data wire works (RP2040 and RP2350 only). */
export const ONE_WIRE_PROTOCOL = 10
/** Protocol version from which an RP2040 or RP2350 runs a cable of two wires on any pins. */
export const ANY_PINS_PROTOCOL = 18
export const canLinkAnyPins = (session: Session) =>
  session.info.protocol >= ANY_PINS_PROTOCOL && (session.info.mcu === 'Rp2040' || session.info.mcu === 'Rp2350')
export const canShareWire = (session: Session) => session.info.protocol >= ONE_WIRE_PROTOCOL && (session.info.mcu === 'Rp2040' || session.info.mcu === 'Rp2350')
/** From this protocol on, keys can be mouse buttons, move the cursor and scroll. */
export const MOUSE_PROTOCOL = 17
export const canMouse = (session: Session) => session.info.protocol >= MOUSE_PROTOCOL
/** Firmware that drives trackballs and has keys for them. */
export const canTrackball = (session: Session) => session.info.protocol >= POINTING_PROTOCOL

/** Where this board's positions start in the keymap. */
export const splitOffset = (hardware: HardwareConfig) => (hardware.split === 'None' ? 0 : hardware.split.Half.offset)

/** Positions in the keymap: this half's own plus the other half's. */
export function positionCount(session: Session): number {
  const own = localPositions(session.hardware)
  if (session.hardware.split === 'None') return own
  const offset = splitOffset(session.hardware)
  return offset > 0 ? offset + own : own + session.split.remote_positions
}

export function isConfigured(session: Session): boolean {
  return session.hardware.matrix !== 'None'
}

/** One piece, or which half of a split: the first half's keys come first in the keymap. */
export function role(session: Session): 'single' | 'first' | 'second' {
  if (session.hardware.split === 'None') return 'single'
  return splitOffset(session.hardware) === 0 ? 'first' : 'second'
}

export async function openSession(transport: Transport, demo?: DemoHalf): Promise<Session> {
  const client = new KeyboardClient(transport)
  const info = await client.info()
  // The client and transport are plain machinery; Vue must not wrap them.
  const session = reactive<Session>({
    id: `kb${++counter}`,
    client: markRaw(client),
    transport: markRaw(transport),
    demo,
    info,
    hardware: await client.hardware(),
    meta: { name: '', controller: '' },
    layout: [],
    layers: [],
    layerColors: [],
    layersWith: [],
    profiles: [],
    combos: [],
    macros: [],
    macroNames: [],
    letterRows: [[], [], []],
    split: { ...NO_SPLIT },
    lighting: noLighting(),
    indicators: { pin: null, active_low: false, list: [] },
    pointing: null,
    power: { ...DEFAULT_POWER },
    lightPower: null,
    bootLightPin: null,
    lights: [],
    pressed: new Set<number>(),
    layerAware: false,
    activeLayers: 1,
    usedLayer: new Map<number, number>(),
    bootLink: '',
    lastKeyAt: -Infinity,
    unsaved: false,
    edits: 0,
    typed: [],
    closed: false,
    setup: false,
  }) as Session
  client.onKey = (pos, pressed) => {
    session.lastKeyAt = performance.now()
    if (pressed) session.pressed.add(pos)
    else {
      session.pressed.delete(pos)
      session.usedLayer.delete(pos)
    }
  }
  client.onResolved = (pos, layer) => {
    // A tap can be decided only after its release; that is no longer held.
    if (session.pressed.has(pos)) session.usedLayer.set(pos, layer)
  }
  client.onLayers = (layers) => {
    session.layerAware = true
    session.activeLayers = layers
  }
  transport.onClose = () => (session.closed = true)
  if (transport instanceof VirtualTransport) {
    transport.onLights = (colors) => (session.lights = colors)
    transport.onHost = (event) => {
      const at = performance.now()
      session.typed.push(event)
      for (const listener of hostListeners) listener(session, event, at)
      if (session.typed.length > 200) session.typed.splice(0, session.typed.length - 200)
    }
  }
  await refresh(session)
  await reserveOwnPins(session)
  session.bootLink = linkOf(session.hardware)
  session.bootLightPin = session.lighting.pin
  await client.watchKeys(true)
  session.setup = !isConfigured(session)
  if (isConfigured(session) && session.layout.length === 0) {
    // Set up by other means (command line, older app): draw a grid so the
    // keys can be seen and arranged.
    await setLayout(session, starterLayout(session.hardware))
  }
  return session
}

/** Read the whole configuration back from the keyboard. */
export async function refresh(session: Session): Promise<void> {
  const { client } = session
  session.hardware = await client.hardware()
  session.split = session.info.protocol >= SPLIT_PROTOCOL ? await client.splitStatus() : { ...NO_SPLIT }
  session.meta = await client.meta()
  session.layout = await client.layout()
  session.profiles = await client.profiles()
  session.combos = await client.combos()
  const layerCount = await client.layerCount()
  // Read as many positions as could be in use, so nothing is lost when the
  // other half is not attached right now.
  const positions = Math.max(positionCount(session), session.layout.length)
  const layers: Action[][] = []
  for (let layer = 0; layer < layerCount; layer++) layers.push(await client.actions(layer, positions))
  session.layers = layers
  const macros: MacroStep[][] = []
  for (let index = 0; index < LIMITS.macros; index++) macros.push(await client.macro(index))
  session.macros = macros
  const names: string[] = []
  if (canNameMacros(session)) for (let index = 0; index < LIMITS.macros; index++) names.push(await client.macroName(index))
  session.macroNames = names
  session.letterRows = canKeepLetterRows(session) ? await client.letterRows() : [[], [], []]
  session.lighting = canLight(session) ? await client.lighting() : noLighting()
  if (canIndicate(session)) session.indicators = await client.indicators()
  if (hasWirelessKeys(session)) session.power = await client.power()
  if (canPowerLights(session)) session.lightPower = await client.lightPower()
  if (canColorLayers(session)) session.layerColors = await client.layerColors()
  if (canJoinLayers(session)) session.layersWith = await client.layersWith()
  if (session.info.protocol >= POINTING_PROTOCOL) session.pointing = await client.pointing()
  session.pressed.clear()
  session.usedLayer.clear()
  for (const listener of listeners) listener(session, 'reset')
}

/** Make sure every layer has an entry for every position. */
export async function fitLayers(session: Session): Promise<void> {
  const positions = Math.max(positionCount(session), session.layout.length)
  for (const [index, layer] of session.layers.entries()) {
    if (layer.length < positions) {
      const more = await session.client.actions(index, positions)
      layer.splice(0, layer.length, ...more)
    }
  }
}

export async function setHardware(session: Session, hardware: HardwareConfig): Promise<void> {
  await session.client.setHardware(hardware)
  session.hardware = hardware
  session.pressed.clear()
  session.usedLayer.clear()
  await fitLayers(session)
  touch(session, 'reset')
}

/**
 * Set up this board's trackball. It takes effect at once; the sensor is
 * asked again shortly after, as setting it up takes a moment.
 */
export async function setPointing(session: Session, config: PointingConfig): Promise<void> {
  await session.client.setPointing(config)
  session.pointing = { config, found: session.pointing?.found ?? null }
  touch(session)
  await new Promise((resolve) => setTimeout(resolve, 400))
  session.pointing = await session.client.pointing()
}

export async function setAction(session: Session, layer: number, pos: number, action: Action): Promise<void> {
  await session.client.setActions(layer, pos, [action])
  session.layers[layer][pos] = action
  touch(session)
}

export async function setLayerCount(session: Session, count: number): Promise<void> {
  await session.client.setLayerCount(count)
  const positions = Math.max(positionCount(session), session.layout.length)
  while (session.layers.length > count) session.layers.pop()
  while (session.layers.length < count) {
    const index = session.layers.length
    // A new layer starts see-through, whatever was stored there before.
    const blank: Action[] = Array(positions).fill('Transparent')
    await session.client.setActions(index, 0, blank)
    session.layers.push(blank)
  }
  touch(session)
}

/** Change the picture of the keys. Shows at once; of several changes in a row only the newest is sent. */
export function setLayout(session: Session, layout: KeyGeometry[]): Promise<void> {
  session.layout = layout
  return sendNewest(session, 'layout', async () => {
    await session.client.setLayout(layout)
    await fitLayers(session)
  })
}

export async function setMeta(session: Session, meta: Meta): Promise<void> {
  await session.client.setMeta(meta)
  session.meta = meta
  touch(session)
}

export async function setProfile(session: Session, index: number, profile: HoldTapProfile): Promise<void> {
  await session.client.setProfile(index, profile)
  session.profiles[index] = profile
  touch(session)
}

export function setCombos(session: Session, combos: Combo[]): Promise<void> {
  session.combos = combos
  return sendNewest(session, 'combos', () => session.client.setCombos(combos))
}

export function setMacro(session: Session, index: number, steps: MacroStep[]): Promise<void> {
  session.macros[index] = steps
  return sendNewest(session, 'macro' + index, () => session.client.setMacro(index, steps))
}

export function setMacroName(session: Session, index: number, name: string): Promise<void> {
  const fitted = fitName(name)
  session.macroNames[index] = fitted
  if (!canNameMacros(session)) return Promise.resolve()
  return sendNewest(session, 'macroName' + index, () => session.client.setMacroName(index, fitted))
}

/**
 * Add the key a plan describes: extend the wiring if needed and draw the
 * key. Everything already set up keeps its key,
 * even where the positions are renumbered. Returns the key's position.
 */
export async function addKey(session: Session, plan: Extract<AddPlan, { ok: true }>): Promise<number> {
  const { client } = session
  const oldLength = Math.max(positionCount(session), session.layout.length, ...session.layers.map((l) => l.length))
  const length = Math.max(plan.pos, ...[...Array(oldLength).keys()].map(plan.move)) + 1
  const layout: KeyGeometry[] = Array.from({ length }, () => ({ ...NO_KEY }))
  session.layout.forEach((key, old) => (layout[plan.move(old)] = key))
  if (hasKey(layout[plan.pos])) throw new Error('That key is already part of the keyboard.')
  layout[plan.pos] = freeSpot(session.layout, plan)
  const layers = session.layers.map((layer) => {
    const moved: Action[] = Array(length).fill('Transparent')
    layer.forEach((action, old) => (moved[plan.move(old)] = action))
    return moved
  })
  const combos = session.combos.map((combo) => ({ ...combo, keys: combo.keys.map(plan.move) }))
  try {
    if (plan.rewired || plan.hardware !== session.hardware) await client.setHardware(plan.hardware)
    await client.setLayout(layout)
    for (const [index, layer] of layers.entries()) await client.setActions(index, 0, layer)
    if (plan.rewired && combos.length) await client.setCombos(combos)
  } catch (error) {
    // Half applied: show what the keyboard really has now.
    await refresh(session).catch(() => {})
    throw error
  }
  session.hardware = plan.hardware
  session.layout = layout
  session.layers = layers
  session.combos = combos
  session.pressed.clear()
  session.usedLayer.clear()
  touch(session, 'reset')
  return plan.pos
}

/** A place to draw an added key: its spot in the grid if that is empty, else under the keyboard. */
function freeSpot(layout: KeyGeometry[], plan: Extract<AddPlan, { ok: true }>): KeyGeometry {
  const matrix = plan.hardware.matrix
  const drawn = layout.filter(hasKey)
  if (matrix !== 'None' && 'Matrix' in matrix) {
    const cols = matrix.Matrix.cols.length
    const spot = { x: (plan.pos % cols) * UNIT, y: Math.floor(plan.pos / cols) * UNIT, w: UNIT, h: UNIT, r: 0 }
    const overlaps = (key: KeyGeometry) =>
      key.x < spot.x + spot.w && spot.x < key.x + key.w && key.y < spot.y + spot.h && spot.y < key.y + key.h
    if (!drawn.some(overlaps)) return spot
  }
  const box = bounds(drawn)
  return { x: Math.round(box.x), y: Math.round(box.y + box.h + UNIT / 4), w: UNIT, h: UNIT, r: 0 }
}

export async function save(session: Session): Promise<void> {
  await session.client.save()
  session.unsaved = false
}

const linkOf = (hardware: HardwareConfig) => JSON.stringify(hardware.split === 'None' ? null : hardware.split.Half.link)

/** From this protocol version the firmware follows a changed light pin or cable setting while it runs. */
export const LIVE_PINS_PROTOCOL = 9
export const followsPins = (session: Session) => session.info.protocol >= LIVE_PINS_PROTOCOL

/** Older firmware: the cable setting or light pin was changed and saved, but it still runs the one it started with. */
export function needsRestart(session: Session): boolean {
  return !followsPins(session) && !session.unsaved && (linkOf(session.hardware) !== session.bootLink || session.lighting.pin !== session.bootLightPin)
}

/**
 * Restart a keyboard with older firmware so a saved cable setting takes effect. A USB
 * keyboard drops off and comes back as a fresh session by itself.
 */
export async function restart(session: Session): Promise<void> {
  session.restarting = !(session.transport instanceof VirtualTransport)
  await session.client.reboot(false)
  if (session.transport instanceof VirtualTransport) {
    await refresh(session)
    session.bootLink = linkOf(session.hardware)
    session.bootLightPin = session.lighting.pin
    await session.client.watchKeys(true)
  }
}

export function exportKeymap(session: Session): Keymap {
  return JSON.parse(
    JSON.stringify({
      layers: session.layers,
      profiles: session.profiles,
      combos: session.combos,
      macros: session.macros,
      layerColors: session.layerColors.slice(0, session.layers.length),
      layersWith: session.layers.map((_, layer) => session.layersWith[layer] ?? 0),
      macroNames: [...Array(LIMITS.macros).keys()].map((index) => session.macroNames[index] ?? ''),
    }),
  )
}

/** Write a keymap to the keyboard, replacing the current one. */
export async function applyKeymap(session: Session, keymap: Keymap): Promise<void> {
  const { client } = session
  await client.setLayerCount(Math.max(1, keymap.layers.length))
  for (const [index, layer] of keymap.layers.entries()) await client.setActions(index, 0, layer)
  for (const [index, profile] of keymap.profiles.slice(0, LIMITS.holdTapProfiles).entries()) await client.setProfile(index, profile)
  await client.setCombos(keymap.combos.slice(0, LIMITS.combos))
  for (let index = 0; index < LIMITS.macros; index++) await client.setMacro(index, keymap.macros[index] ?? [])
  if (canColorLayers(session)) await client.setLayerColors((keymap.layerColors ?? []).slice(0, session.info.max_layers))
  if (canJoinLayers(session)) await client.setLayersWith(keymap.layersWith ?? [])
  if (canNameMacros(session)) for (let index = 0; index < LIMITS.macros; index++) await client.setMacroName(index, fitName(keymap.macroNames?.[index] ?? ''))
  touch(session, 'reset')
}

/**
 * The keyboard as a shareable file. For a split, pass the other half's
 * hardware so the file can set up both.
 */
export function exportDefinition(session: Session, otherHalf?: HardwareConfig): Definition {
  const own = session.pointing?.config.sensor ? session.pointing.config : undefined
  const halves: Definition['halves'] = [{ hardware: session.hardware, pointing: own }]
  if (otherHalf) halves.push({ hardware: otherHalf })
  return JSON.parse(
    JSON.stringify({
      schema: DEFINITION_SCHEMA,
      name: session.meta.name || 'My keyboard',
      controller: session.meta.controller,
      mcu: session.info.mcu,
      halves,
      layout: session.layout,
      keymap: exportKeymap(session),
      letterRows: session.letterRows.some((row) => row.length) ? session.letterRows : undefined,
      lighting: session.lighting.pin === null ? undefined : session.lighting,
    }),
  )
}

/** Configure this board as half number `half` of a definition. */
export async function applyDefinition(session: Session, definition: Definition, half = 0): Promise<void> {
  const hardware = definition.halves[half]?.hardware
  if (!hardware) throw new Error('The keyboard file has no such half.')
  await session.client.setHardware(hardware)
  await session.client.setMeta({
    name: definition.name.slice(0, LIMITS.nameLength),
    controller: definition.controller.slice(0, LIMITS.nameLength),
  })
  // Both halves of a split hold the whole keymap; the lights are the first half's.
  await session.client.setLayout(definition.layout)
  await applyKeymap(session, definition.keymap)
  if (canKeepLetterRows(session)) await session.client.setLetterRows(fitRows(definition.letterRows))
  if (half === 0 && definition.lighting && canLight(session)) await session.client.setLighting(definition.lighting)
  const pointing = definition.halves[half]?.pointing
  if (pointing && canTrackball(session)) await session.client.setPointing(pointing)
  await session.client.save()
  await refresh(session)
  session.unsaved = false
}

/** A grid for the switches, then per knob its place in the picture and an empty entry. */
export function starterLayout(hardware: HardwareConfig, populated?: number[]): KeyGeometry[] {
  const layout = gridLayout(wiringParts(hardware), populated)
  hardware.encoders.forEach(() => layout.push(knobSpot(layout), { ...NO_KEY }))
  return layout
}

/** Key positions that are a knob's picture: the first of its two positions. */
export function knobPositions(session: Session): number[] {
  const count = session.hardware.encoders.length
  const first = splitOffset(session.hardware) + localPositions(session.hardware) - 2 * count
  return [...Array(count).keys()].map((index) => first + 2 * index)
}

/** A free place for a knob: above the keys, after the knobs already there. */
export function knobSpot(layout: KeyGeometry[]): KeyGeometry {
  const box = bounds(layout)
  const y = Math.round(box.y - UNIT * 1.25)
  const taken = layout.filter((key) => hasKey(key) && key.y === y).length
  return { x: Math.round(box.x + taken * UNIT * 1.25), y, w: UNIT, h: UNIT, r: 0 }
}

/** Protocol version from which both halves of a split show the same on their lights. */
export const SHARED_LIGHTS_PROTOCOL = 12
export const sharesLights = (session: Session) => session.info.protocol >= SHARED_LIGHTS_PROTOCOL

/** What both halves of a split must agree on, as text to compare. `lights`: what their lights show is part of it. */
function sharedPart(session: Session, lights: boolean): string {
  const keymap = exportKeymap(session)
  // No colour chosen and colour 0 are the same thing.
  const part = [
    session.layout,
    { ...keymap, layerColors: keymap.layers.map((_, layer) => keymap.layerColors?.[layer] ?? 0) },
    lights ? [session.lighting.keys, session.lighting.underglow] : [],
  ]
  // What was read from a keyboard and what was made here list their fields in different orders.
  const sorted = (_: string, value: unknown) =>
    value && typeof value === 'object' && !Array.isArray(value)
      ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)))
      : value
  return JSON.stringify(part, sorted)
}

/**
 * Make `to` hold the same keymap and key shapes as `from`, and make the
 * second half's positions start where the first half's end. Does nothing
 * where the two agree already. Returns whether anything was written.
 */
export async function alignHalves(from: Session, to: Session): Promise<boolean> {
  // Writing to one half must not echo back to the other while this runs.
  const mirrors = [from.client.mirror, to.client.mirror]
  from.client.mirror = to.client.mirror = undefined
  try {
    if (to.stale) await refresh(to)
    to.stale = false
    let changed = false
    const [first, second] = splitOffset(from.hardware) <= splitOffset(to.hardware) ? [from, to] : [to, from]
    const offset = localPositions(first.hardware)
    const split = second.hardware.split
    if (split !== 'None' && split.Half.offset !== offset) {
      await setHardware(second, { ...second.hardware, split: { Half: { ...split.Half, offset } } })
      changed = true
    }
    const lights = sharesLights(from) && sharesLights(to)
    if (sharedPart(from, lights) !== sharedPart(to, lights)) {
      await to.client.setLayout(from.layout)
      await applyKeymap(to, exportKeymap(from))
      await refresh(to)
      if (lights) await setLighting(to, { ...to.lighting, keys: from.lighting.keys, underglow: from.lighting.underglow })
      touch(to, 'reset')
      changed = true
    }
    if (from.meta.name !== to.meta.name) {
      await setMeta(to, { ...to.meta, name: from.meta.name })
      changed = true
    }
    return changed
  } finally {
    ;[from.client.mirror, to.client.mirror] = mirrors
  }
}
