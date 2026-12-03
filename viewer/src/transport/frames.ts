export const FRAME_META = 1
export const FRAME_ART = 2
export const HEADER_SIZE = 7

export type Assembled =
  | { type: typeof FRAME_META; seq: number; data: Uint8Array }
  | { type: typeof FRAME_ART; seq: number; data: Uint8Array | null }

/** s が cur より新しいか（u16 ラップアラウンド考慮） */
export function isNewer(s: number, cur: number): boolean {
  const d = (s - cur + 65536) % 65536
  return d >= 1 && d <= 32768
}

interface Pending {
  total: number
  chunks: Map<number, Uint8Array>
}

/**
 * フレーム [type u8][seq u16 LE][index u16 LE][total u16 LE][payload] を再構成する。
 * 新しい seq が来たら古い seq の途中データは破棄、古い seq のフレームは無視する。
 */
export class FrameReassembler {
  private curSeq: number | null = null
  private pending = new Map<number, Pending>()
  private done = new Set<number>()

  reset() {
    this.curSeq = null
    this.pending.clear()
    this.done.clear()
  }

  push(bytes: Uint8Array): Assembled | null {
    if (bytes.length < HEADER_SIZE) return null
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    const type = dv.getUint8(0)
    const seq = dv.getUint16(1, true)
    const index = dv.getUint16(3, true)
    const total = dv.getUint16(5, true)
    if (type !== FRAME_META && type !== FRAME_ART) return null

    if (this.curSeq === null || isNewer(seq, this.curSeq)) {
      this.curSeq = seq
      this.pending.clear()
      this.done.clear()
    } else if (seq !== this.curSeq) {
      return null // 古い seq
    }
    if (this.done.has(type)) return null // 完了済み（再送など）

    if (type === FRAME_ART && total === 0) {
      this.done.add(type)
      return { type: FRAME_ART, seq, data: null }
    }
    if (total === 0 || index >= total) return null

    let p = this.pending.get(type)
    if (!p || p.total !== total) {
      p = { total, chunks: new Map() }
      this.pending.set(type, p)
    }
    if (!p.chunks.has(index)) p.chunks.set(index, bytes.slice(HEADER_SIZE))
    if (p.chunks.size < total) return null

    let len = 0
    for (let i = 0; i < total; i++) len += p.chunks.get(i)!.length
    const out = new Uint8Array(len)
    let off = 0
    for (let i = 0; i < total; i++) {
      const c = p.chunks.get(i)!
      out.set(c, off)
      off += c.length
    }
    this.pending.delete(type)
    this.done.add(type)
    return type === FRAME_META ? { type: FRAME_META, seq, data: out } : { type: FRAME_ART, seq, data: out }
  }
}

/** マジックバイトから画像 MIME を判定（不明なら image/jpeg） */
export function detectImageMime(b: Uint8Array): string {
  if (b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return 'image/jpeg'
  if (b.length >= 4 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47) return 'image/png'
  if (
    b.length >= 12 &&
    b[0] === 0x52 && b[1] === 0x49 && b[2] === 0x46 && b[3] === 0x46 &&
    b[8] === 0x57 && b[9] === 0x45 && b[10] === 0x42 && b[11] === 0x50
  )
    return 'image/webp'
  return 'image/jpeg'
}
