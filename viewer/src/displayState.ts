import type { TrackMeta } from './types'

/**
 * 表示状態のステートマシン（純粋）。
 * 曲が変わったとき、新しいアートが届くまで「旧曲名＋旧アート＋旧帯」を保ったまま new meta を incoming として待機させ、
 * アートが揃った瞬間に曲名・帯・アート・帯色を一度に切り替える。A は準備済みアート（URL・帯色など）の不透明な型。
 */
export interface DisplayState<A> {
  shown: TrackMeta | null
  shownArt: A | null
  /** アートが解決済み（表示済み・または「なし」と確定）の seq */
  shownArtSeq: number
  /** shown のアートを待っている seq（-1: 待っていない） */
  pendingSeq: number
  incoming: TrackMeta | null
  /** incoming の待機が始まるたびに増える（タイマーのキー） */
  epoch: number
}

export type DisplayAction<A> =
  | { type: 'meta'; meta: TrackMeta; hold: number }
  | { type: 'art'; seq: number; art: A | null }
  /** incoming の待機タイムアウト（epoch が一致するときだけ有効） */
  | { type: 'timeout'; epoch: number }
  /** 20s 待っても来ない: 待機をやめる（incoming ならプレースホルダーで切替） */
  | { type: 'giveup'; seq: number }

export function initialDisplayState<A>(): DisplayState<A> {
  return { shown: null, shownArt: null, shownArtSeq: -1, pendingSeq: -1, incoming: null, epoch: 0 }
}

export function sameTrack(a: TrackMeta, b: TrackMeta): boolean {
  return a.title === b.title && a.artist === b.artist
}

/** art イベントを受け付けるか（準備前の事前判定用） */
export function acceptsArt<A>(s: DisplayState<A>, seq: number): boolean {
  if (s.incoming && seq === s.incoming.seq) return true
  return !!s.shown && seq === s.shown.seq && seq !== s.shownArtSeq
}

/** 待っているアートの seq（再送・諦めタイマーの対象）。なければ -1 */
export function waitingSeq<A>(s: DisplayState<A>): number {
  return s.incoming ? s.incoming.seq : s.pendingSeq
}

function switchTo<A>(s: DisplayState<A>, meta: TrackMeta, art: A | null, artSeq: number, pendingSeq: number): DisplayState<A> {
  return { ...s, shown: meta, shownArt: art, shownArtSeq: artSeq, pendingSeq, incoming: null }
}

export function displayReducer<A>(s: DisplayState<A>, a: DisplayAction<A>): DisplayState<A> {
  switch (a.type) {
    case 'meta': {
      const m = a.meta
      // 表示中と同じ曲: 待機中の incoming は破棄し、アートの差し替えだけ（帯は動かさない）
      if (s.shown && sameTrack(s.shown, m)) {
        const base = { ...s, incoming: null }
        if (m.seq === s.shownArtSeq) return { ...base, shown: m }
        if (m.hasArt) return { ...base, shown: m, pendingSeq: m.seq }
        return { ...base, shown: m, shownArt: null, shownArtSeq: m.seq, pendingSeq: -1 }
      }
      if (!m.hasArt) return switchTo(s, m, null, m.seq, -1)
      // hold=0: 即切替。旧アートは出さずプレースホルダーで、アートは後から crossfade
      if (a.hold <= 0) return switchTo(s, m, null, -1, m.seq)
      const same = s.incoming && sameTrack(s.incoming, m)
      return { ...s, incoming: m, epoch: same ? s.epoch : s.epoch + 1 }
    }
    case 'art': {
      if (s.incoming && a.seq === s.incoming.seq) return switchTo(s, s.incoming, a.art, a.seq, -1)
      if (s.shown && a.seq === s.shown.seq && a.seq !== s.shownArtSeq) return { ...s, shownArt: a.art, shownArtSeq: a.seq, pendingSeq: -1 }
      return s
    }
    case 'timeout': {
      if (!s.incoming || a.epoch !== s.epoch) return s
      return switchTo(s, s.incoming, null, -1, s.incoming.seq)
    }
    case 'giveup': {
      if (s.incoming && s.incoming.seq === a.seq) return switchTo(s, s.incoming, null, a.seq, -1)
      if (s.pendingSeq === a.seq) return { ...s, pendingSeq: -1 }
      return s
    }
  }
}
