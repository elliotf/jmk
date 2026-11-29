import { readFileSync } from 'node:fs'
import { beforeAll, describe, expect, it } from 'vitest'
import { DEMOS } from '../../src/lib/demos'
import { describeBasic, legend, TRACKBALL_ACTIONS } from '../../src/lib/keycodes'
import type { PointingConfig } from '../../src/lib/protocol'
import { applyDefinition, canTrackball, exportDefinition, openSession, pinsInUse, setHardware, setLayout, setMeta, setPointing, starterLayout, type Session } from '../../src/lib/session'
import { advanceVirtualTime, VirtualTransport } from '../../src/lib/transport'
import { loadBridge } from '../../src/lib/wasm'

beforeAll(async () => {
  await loadBridge(readFileSync(new URL('../../src/wasm/jmk.wasm', import.meta.url)))
})

/** Run an async action while virtual time keeps moving. */
async function during<T>(work: Promise<T>): Promise<T> {
  const pump = setInterval(() => advanceVirtualTime(5), 1)
  try {
    return await work
  } finally {
    clearInterval(pump)
  }
}

let uid = 230
async function macropad(): Promise<Session> {
  const demo = DEMOS.find((d) => d.id === 'macropad')!
  return during(openSession(new VirtualTransport(demo.name, demo.halves[0].wiring, uid++), demo.halves[0]))
}

const BALL: PointingConfig = {
  sensor: { sck: 20, mosi: 21, miso: 22, cs: 23 },
  cpi: 1200,
  swap_xy: true,
  invert_x: false,
  invert_y: false,
  scroll: true,
  scroll_counts: 120,
}

describe('trackballs', () => {
  it('are set up from the app and read back, sensor not found on a virtual board', async () => {
    const session = await macropad()
    expect(canTrackball(session)).toBe(true)
    expect(session.pointing?.config.sensor).toBeNull()
    await during(setPointing(session, BALL))
    expect(session.pointing).toEqual({ config: BALL, found: null })
    expect(session.unsaved).toBe(true)
    // A pin used twice is refused, and the setting stays as it was.
    await expect(during(setPointing(session, { ...BALL, sensor: { ...BALL.sensor!, sck: 21 } }))).rejects.toThrow()
    expect(session.pointing?.config).toEqual(BALL)
  })

  it('should avoid using pins already in use', async () => {
    const session = await macropad()
    const usable = [...Array(48).keys()].filter((pin) => Math.floor(session.info.usable_pins / 2 ** pin) % 2 === 1)
    // Keys on the first two pins, where a trackball once went by default.
    const keys = usable.slice(0, 2)
    await during(setHardware(session, { ...session.hardware, matrix: { Direct: { pins: keys, active_high: false } } }))
    const used = pinsInUse(session)
    expect([...used]).toEqual(expect.arrayContaining(keys))
    // The first four pins not in use, taken without looking as the
    // trackball card does, are accepted.
    const [sck, mosi, miso, cs] = usable.filter((pin) => !used.has(pin))
    await during(setPointing(session, { ...BALL, sensor: { sck, mosi, miso, cs } }))
    expect(pinsInUse(session)).toEqual(new Set([...used, sck, mosi, miso, cs]))
  })

  it("leaves the board's own parts alone: the app reserves their pins", async () => {
    const session = await macropad()
    // Set up before the app did that: a key on the Pico's LED pin, nothing reserved.
    await during(setHardware(session, { ...session.hardware, matrix: { Direct: { pins: [2, 25], active_high: false } } }))
    await during(setMeta(session, { name: 'Old', controller: 'pico' }))
    await during(setLayout(session, starterLayout(session.hardware)))
    expect(session.hardware.reserved_pins).toEqual([])

    const demo = DEMOS.find((d) => d.id === 'macropad')!
    const again = await during(openSession((session.transport as VirtualTransport).again(), demo.halves[0]))
    // Power mode, USB power sense and supply sense; the LED pin carries a key.
    expect(again.hardware.reserved_pins).toEqual([23, 24, 29])
    expect(again.unsaved).toBe(false)
  })

  it('travel with a keyboard file', async () => {
    const session = await macropad()
    await during(setPointing(session, BALL))
    const file = exportDefinition(session)
    expect(file.halves[0].pointing).toEqual(BALL)

    const other = await macropad()
    await during(applyDefinition(other, file))
    expect(other.pointing?.config).toEqual(BALL)
  })

  it('have keys with names and short labels', () => {
    for (const each of TRACKBALL_ACTIONS) {
      expect(describeBasic(each.basic)).toBe(each.name)
      expect(legend({ Basic: each.basic }).main).toBe(each.label)
    }
    expect(describeBasic({ Pointing: 'AxisLock' })).toBe('Scroll axis lock')
  })
})
