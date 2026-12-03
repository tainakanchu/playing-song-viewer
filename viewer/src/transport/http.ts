import type { Transport, TransportHandlers } from '../types'
import { normalizeMeta } from '../types'

export async function probeHttp(timeoutMs = 2000): Promise<boolean> {
  try {
    const ctl = new AbortController()
    const t = setTimeout(() => ctl.abort(), timeoutMs)
    const r = await fetch('/api/state', { signal: ctl.signal, cache: 'no-store' })
    clearTimeout(t)
    return r.ok && (r.headers.get('content-type') ?? '').includes('json')
  } catch {
    return false
  }
}

export class HttpTransport implements Transport {
  kind = 'http' as const
  needsGesture = false
  private es: EventSource | null = null
  private lastSeq = -1
  private stopped = false

  constructor(private h: TransportHandlers) {}

  async start() {
    this.h.onStatus('connecting')
    try {
      const r = await fetch('/api/state', { cache: 'no-store' })
      if (r.ok) this.handle(await r.json())
    } catch {
      /* EventSource が再試行する */
    }
    this.openEs()
  }

  private openEs() {
    if (this.stopped) return
    const es = new EventSource('/api/events')
    this.es = es
    es.onopen = () => {
      this.lastSeq = -1
      this.h.onStatus('connected')
    }
    es.onerror = () => {
      this.h.onStatus('reconnecting')
      if (es.readyState === EventSource.CLOSED) {
        es.close()
        setTimeout(() => this.openEs(), 2000)
      }
    }
    es.addEventListener('meta', (e) => {
      try {
        this.handle(JSON.parse((e as MessageEvent).data))
      } catch (err) {
        console.warn(err)
      }
    })
  }

  private handle(raw: Record<string, unknown>) {
    const meta = normalizeMeta(raw)
    if (meta.seq === this.lastSeq) return
    this.lastSeq = meta.seq
    this.h.onMeta(meta)
    if (!meta.hasArt) {
      this.h.onArt(meta.seq, null)
      return
    }
    fetch(`/api/art?seq=${meta.seq}`)
      .then((r) => (r.ok ? r.blob() : null))
      .then((b) => this.h.onArt(meta.seq, b))
      .catch(() => this.h.onArt(meta.seq, null))
  }

  stop() {
    this.stopped = true
    this.es?.close()
  }
}
