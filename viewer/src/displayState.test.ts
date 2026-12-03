import { describe, expect, it } from 'vitest'
import { displayReducer, initialDisplayState, acceptsArt, waitingSeq, type DisplayAction, type DisplayState } from './displayState'
import type { TrackMeta } from './types'

const meta = (seq: number, title: string, artist = 'X', hasArt = true): TrackMeta => ({ seq, title, artist, album: '', genre: '', bpm: null, hasArt })
const run = (s: DisplayState<string>, ...as: DisplayAction<string>[]) => as.reduce((st, a) => displayReducer(st, a), s)
const m = (mt: TrackMeta, hold = 3000): DisplayAction<string> => ({ type: 'meta', meta: mt, hold })
const art = (seq: number, a: string | null = `art${seq}`): DisplayAction<string> => ({ type: 'art', seq, art: a })

const shownA = () => run(initialDisplayState<string>(), m(meta(1, 'A', 'X', false)), m(meta(2, 'A', 'X', true)), art(2))

describe('displayReducer', () => {
  it('first meta with art waits for art, then shows everything at once', () => {
    let s = run(initialDisplayState<string>(), m(meta(1, 'A')))
    expect(s.shown).toBeNull()
    expect(s.incoming?.title).toBe('A')
    s = run(s, art(1))
    expect(s.shown?.title).toBe('A')
    expect(s.shownArt).toBe('art1')
    expect(s.incoming).toBeNull()
  })

  it('atomic switch: keeps old title+art until new art arrives', () => {
    let s = shownA()
    expect(s.shownArt).toBe('art2')
    s = run(s, m(meta(3, 'B')))
    expect(s.shown?.title).toBe('A')
    expect(s.shownArt).toBe('art2')
    expect(s.incoming?.title).toBe('B')
    s = run(s, art(3))
    expect(s.shown?.title).toBe('B')
    expect(s.shownArt).toBe('art3')
    expect(s.incoming).toBeNull()
    expect(s.pendingSeq).toBe(-1)
  })

  it('old art arriving for a stale seq is ignored while staged', () => {
    const s = run(shownA(), m(meta(3, 'B')), art(2, 'late-old'))
    expect(s.shown?.title).toBe('A')
    expect(s.shownArt).toBe('art2')
  })

  it('timeout switches to placeholder; late art crossfades without a new meta', () => {
    let s = run(shownA(), m(meta(3, 'B')))
    s = run(s, { type: 'timeout', epoch: s.epoch })
    expect(s.shown?.title).toBe('B')
    expect(s.shownArt).toBeNull()
    expect(s.pendingSeq).toBe(3)
    const shownMeta = s.shown
    s = run(s, art(3))
    expect(s.shownArt).toBe('art3')
    expect(s.shown).toBe(shownMeta) // meta 不変 = 帯は動かない
    expect(s.pendingSeq).toBe(-1)
  })

  it('stale timeout (old epoch) is ignored', () => {
    let s = run(shownA(), m(meta(3, 'B')))
    const old = s.epoch
    s = run(s, m(meta(4, 'C')))
    s = run(s, { type: 'timeout', epoch: old })
    expect(s.shown?.title).toBe('A')
    expect(s.incoming?.title).toBe('C')
  })

  it('hasArt=false switches immediately with placeholder', () => {
    const s = run(shownA(), m(meta(3, 'B', 'X', false)))
    expect(s.shown?.title).toBe('B')
    expect(s.shownArt).toBeNull()
    expect(s.pendingSeq).toBe(-1)
    expect(s.incoming).toBeNull()
  })

  it('newer meta supersedes staged one and restarts timer (epoch)', () => {
    let s = run(shownA(), m(meta(3, 'B')))
    const e = s.epoch
    s = run(s, m(meta(4, 'C')))
    expect(s.incoming?.title).toBe('C')
    expect(s.epoch).toBe(e + 1)
    expect(s.shown?.title).toBe('A')
    s = run(s, art(3)) // B のアートは捨てる
    expect(s.shown?.title).toBe('A')
    s = run(s, art(4))
    expect(s.shown?.title).toBe('C')
    expect(s.shownArt).toBe('art4')
  })

  it('same incoming track with new seq keeps the timer', () => {
    let s = run(shownA(), m(meta(3, 'B')))
    const e = s.epoch
    s = run(s, m(meta(4, 'B')))
    expect(s.epoch).toBe(e)
    expect(s.incoming?.seq).toBe(4)
  })

  it('same-track seq bump: only art is swapped, shown meta stays same track', () => {
    let s = run(initialDisplayState<string>(), m(meta(1, 'A', 'X', false)))
    expect(s.shown?.seq).toBe(1)
    s = run(s, m(meta(2, 'A', 'X', true)))
    expect(s.incoming).toBeNull()
    expect(s.pendingSeq).toBe(2)
    expect(s.shown?.seq).toBe(2)
    s = run(s, art(2))
    expect(s.shownArt).toBe('art2')
    expect(s.pendingSeq).toBe(-1)
  })

  it('returning to the shown track cancels staging', () => {
    const s = run(shownA(), m(meta(3, 'B')), m(meta(4, 'A', 'X', true)))
    expect(s.incoming).toBeNull()
    expect(s.shown?.title).toBe('A')
  })

  it('hold=0: switch immediately with placeholder (never old art), art fades in later', () => {
    let s = run(shownA(), m(meta(3, 'B'), 0))
    expect(s.shown?.title).toBe('B')
    expect(s.shownArt).toBeNull()
    expect(s.pendingSeq).toBe(3)
    s = run(s, art(3))
    expect(s.shownArt).toBe('art3')
  })

  it('giveup: staged switches to placeholder; pending is cleared', () => {
    let s = run(shownA(), m(meta(3, 'B')), { type: 'giveup', seq: 3 })
    expect(s.shown?.title).toBe('B')
    expect(s.shownArt).toBeNull()
    expect(s.pendingSeq).toBe(-1)
    s = run(shownA(), m(meta(3, 'A', 'X', true)), { type: 'giveup', seq: 3 })
    expect(s.pendingSeq).toBe(-1)
    expect(s.shownArt).toBe('art2') // 同じ曲の旧アートは残す
  })

  it('acceptsArt / waitingSeq', () => {
    const s = run(shownA(), m(meta(3, 'B')))
    expect(acceptsArt(s, 3)).toBe(true)
    expect(acceptsArt(s, 2)).toBe(false)
    expect(waitingSeq(s)).toBe(3)
    expect(waitingSeq(shownA())).toBe(-1)
  })
})
