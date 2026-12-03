import { describe, expect, it } from 'vitest'
import { resolveConfig } from './config'

function mem() {
  const m = new Map<string, string>()
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) }
}

describe('resolveConfig', () => {
  it('defaults', () => {
    expect(resolveConfig('', mem())).toEqual({ qr: true, mode: null, any: false, hold: 3000 })
  })
  it('persists params and reuses them without query', () => {
    const s = mem()
    expect(resolveConfig('?qr=0&mode=ble&any=1&hold=1500', s)).toEqual({ qr: false, mode: 'ble', any: true, hold: 1500 })
    expect(resolveConfig('', s)).toEqual({ qr: false, mode: 'ble', any: true, hold: 1500 })
  })
  it('reset clears', () => {
    const s = mem()
    resolveConfig('?qr=0', s)
    expect(resolveConfig('?reset=1', s).qr).toBe(true)
    expect(resolveConfig('', s).qr).toBe(true)
  })
  it('hold: 0 allowed, invalid falls back', () => {
    expect(resolveConfig('?hold=0', mem()).hold).toBe(0)
    expect(resolveConfig('?hold=abc', mem()).hold).toBe(3000)
    expect(resolveConfig('?hold=-5', mem()).hold).toBe(3000)
  })
  it('ignores invalid mode and null store', () => {
    expect(resolveConfig('?mode=x', mem()).mode).toBeNull()
    expect(resolveConfig('?qr=0', null).qr).toBe(false)
  })
})
