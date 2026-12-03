export interface TrackMeta {
  seq: number
  title: string
  artist: string
  album: string
  genre: string
  bpm: number | null
  hasArt: boolean
}

export type ConnStatus = 'idle' | 'connecting' | 'connected' | 'reconnecting' | 'error'

export interface TransportHandlers {
  onMeta(meta: TrackMeta): void
  /** blob === null: アートなし */
  onArt(seq: number, blob: Blob | null): void
  onStatus(status: ConnStatus): void
}

export interface Transport {
  kind: 'ble' | 'http' | 'demo'
  /** BLE のようにユーザー操作が必要な接続開始 */
  needsGesture: boolean
  start(): void | Promise<void>
  /** ユーザー操作内で呼ぶ（BLE: chooser を出す） */
  connect?(): Promise<void>
  /** 現在の状態の再送要求 */
  resend?(): void | Promise<void>
  stop(): void
}

export function normalizeMeta(raw: Partial<TrackMeta> & Record<string, unknown>): TrackMeta {
  return {
    seq: Number(raw.seq ?? 0),
    title: String(raw.title ?? ''),
    artist: String(raw.artist ?? ''),
    album: String(raw.album ?? ''),
    genre: String(raw.genre ?? ''),
    bpm: typeof raw.bpm === 'number' ? raw.bpm : null,
    hasArt: Boolean(raw.hasArt),
  }
}
