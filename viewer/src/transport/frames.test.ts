import { describe, expect, it } from 'vitest'
import { FrameReassembler, detectImageMime, isNewer } from './frames'

function frame(type: number, seq: number, index: number, total: number, payload: number[]) {
  const b = new Uint8Array(7 + payload.length)
  const dv = new DataView(b.buffer)
  dv.setUint8(0, type)
  dv.setUint16(1, seq, true)
  dv.setUint16(3, index, true)
  dv.setUint16(5, total, true)
  b.set(payload, 7)
  return b
}

describe('isNewer', () => {
  it('handles wrap-around', () => {
    expect(isNewer(1, 0)).toBe(true)
    expect(isNewer(0, 65535)).toBe(true)
    expect(isNewer(65535, 0)).toBe(false)
    expect(isNewer(5, 5)).toBe(false)
    expect(isNewer(100, 40000)).toBe(true)
  })
})

describe('FrameReassembler', () => {
  it('reassembles out-of-order chunks', () => {
    const r = new FrameReassembler()
    expect(r.push(frame(2, 1, 2, 3, [5, 6]))).toBeNull()
    expect(r.push(frame(2, 1, 0, 3, [1, 2]))).toBeNull()
    const out = r.push(frame(2, 1, 1, 3, [3, 4]))
    expect(out).toEqual({ type: 2, seq: 1, data: new Uint8Array([1, 2, 3, 4, 5, 6]) })
  })

  it('interleaves meta and art of same seq', () => {
    const r = new FrameReassembler()
    expect(r.push(frame(2, 7, 0, 2, [9]))).toBeNull()
    const m = r.push(frame(1, 7, 0, 1, [123, 125]))
    expect(m?.type).toBe(1)
    const a = r.push(frame(2, 7, 1, 2, [8]))
    expect(a).toEqual({ type: 2, seq: 7, data: new Uint8Array([9, 8]) })
  })

  it('discards old seq and drops partial data on newer seq', () => {
    const r = new FrameReassembler()
    r.push(frame(2, 10, 0, 2, [1]))
    expect(r.push(frame(1, 11, 0, 1, [1]))?.seq).toBe(11)
    expect(r.push(frame(2, 10, 1, 2, [2]))).toBeNull() // 古い
    expect(r.push(frame(2, 11, 0, 1, [4]))?.data).toEqual(new Uint8Array([4]))
  })

  it('handles seq wrap 65535 -> 0', () => {
    const r = new FrameReassembler()
    expect(r.push(frame(1, 65535, 0, 1, [1]))?.seq).toBe(65535)
    expect(r.push(frame(1, 0, 0, 1, [2]))?.seq).toBe(0)
    expect(r.push(frame(1, 65535, 0, 1, [1]))).toBeNull()
  })

  it('art total=0 means no artwork', () => {
    const r = new FrameReassembler()
    expect(r.push(frame(2, 3, 0, 0, []))).toEqual({ type: 2, seq: 3, data: null })
  })

  it('ignores duplicates after completion and short frames', () => {
    const r = new FrameReassembler()
    expect(r.push(frame(1, 1, 0, 1, [1]))).not.toBeNull()
    expect(r.push(frame(1, 1, 0, 1, [1]))).toBeNull()
    expect(r.push(new Uint8Array(3))).toBeNull()
    r.reset()
    expect(r.push(frame(1, 1, 0, 1, [1]))).not.toBeNull()
  })
})

describe('detectImageMime', () => {
  it('detects by magic bytes', () => {
    expect(detectImageMime(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe('image/jpeg')
    expect(detectImageMime(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0]))).toBe('image/png')
    const w = new Uint8Array(12)
    w.set([0x52, 0x49, 0x46, 0x46], 0)
    w.set([0x57, 0x45, 0x42, 0x50], 8)
    expect(detectImageMime(w)).toBe('image/webp')
    expect(detectImageMime(new Uint8Array([1, 2]))).toBe('image/jpeg')
  })
})
