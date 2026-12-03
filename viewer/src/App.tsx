import { useCallback, useEffect, useRef, useState } from 'react'
import { Fade } from './Fade'
import { Obi } from './Obi'
import { useObiColor, type ObiColor } from './obiColor'
import { useScreen } from './useScreen'
import { loadConfig } from './config'
import { BleTransport } from './transport/ble'
import { HttpTransport, probeHttp } from './transport/http'
import { DemoTransport } from './transport/demo'
import type { ConnStatus, TrackMeta, Transport } from './types'

const params = new URLSearchParams(location.search)
const cfg = loadConfig()
const showQr = cfg.qr

type Mode = 'ble' | 'http' | 'demo' | 'none' | null

async function pickMode(): Promise<Mode> {
  if (params.get('demo') === '1') return 'demo'
  if (cfg.mode) return cfg.mode
  const hasBle = !!(navigator as Navigator & { bluetooth?: unknown }).bluetooth
  if (location.protocol === 'https:' && hasBle) return 'ble'
  if (await probeHttp()) return 'http'
  return hasBle ? 'ble' : 'none'
}

export function App() {
  useScreen()
  const [mode, setMode] = useState<Mode>(null)
  const [status, setStatus] = useState<ConnStatus>('idle')
  const [meta, setMeta] = useState<TrackMeta | null>(null)
  const [art, setArt] = useState<string | null>(null)
  const [artPending, setArtPending] = useState(false)
  const transport = useRef<Transport | null>(null)
  const seqRef = useRef<number>(-1)
  const artUrl = useRef<string | null>(null)
  const artSeq = useRef<number>(-1) // アート表示済み（解決済み）の seq

  const replaceArt = useCallback((url: string | null) => {
    const old = artUrl.current
    artUrl.current = url
    setArt(url)
    if (old) setTimeout(() => URL.revokeObjectURL(old), 2500)
  }, [])
  useEffect(() => {
    let dead = false
    void pickMode().then((m) => !dead && setMode(m))
    return () => {
      dead = true
    }
  }, [])

  useEffect(() => {
    if (!mode || mode === 'none') return
    const handlers = {
      onStatus: setStatus,
      onMeta: (m: TrackMeta) => {
        const same = m.seq === seqRef.current && m.seq === artSeq.current
        seqRef.current = m.seq
        setMeta(m)
        if (same) return // 既に表示済みの seq: アートを pending に戻さない
        if (m.hasArt) setArtPending(true)
        else {
          artSeq.current = m.seq
          setArtPending(false)
          replaceArt(null)
        }
      },
      onArt: (seq: number, blob: Blob | null) => {
        if (seq !== seqRef.current || seq === artSeq.current) return
        artSeq.current = seq
        setArtPending(false)
        replaceArt(blob ? URL.createObjectURL(blob) : null)
      },
    }
    const t: Transport = mode === 'ble' ? new BleTransport(handlers, cfg.any) : mode === 'http' ? new HttpTransport(handlers) : new DemoTransport(handlers)
    transport.current = t
    void t.start()
    return () => t.stop()
  }, [mode, replaceArt])

  // アートが来ない場合: 8s で再送要求、20s でプレースホルダーに
  useEffect(() => {
    if (!artPending) return
    const t1 = setTimeout(() => void transport.current?.resend?.(), 8000)
    const t2 = setTimeout(() => {
      setArtPending(false)
      replaceArt(null)
    }, 20000)
    return () => {
      clearTimeout(t1)
      clearTimeout(t2)
    }
  }, [artPending, meta?.seq, replaceArt])

  // 全画面は useScreen の click ハンドラが後続で行う（requestDevice に user activation を先に使わせる）
  const connect = useCallback(() => {
    void transport.current?.connect?.()
  }, [])

  // 接続済みの間は誤操作防止のため長押し(約1秒)でチューザを開く
  const holdTimer = useRef(0)
  const dotDown = () => {
    if (status !== 'connected') return
    holdTimer.current = window.setTimeout(connect, 1000)
  }
  const dotUp = () => clearTimeout(holdTimer.current)
  const dotClick = () => {
    if (status !== 'connected') connect()
  }

  const color = useObiColor(art)
  const showButton = mode === 'ble' && status !== 'connected' && !meta
  const dot = status === 'connected' ? 'ok' : status === 'idle' ? 'off' : 'warn'

  return (
    <div className="root" style={{ backgroundColor: color.ground }}>
      <Fade className="bg" src={art} render={(s) => <img src={s} alt="" className="bg-img" />} />
      {meta ? <Track meta={meta} art={art} pending={artPending} color={color} /> : !showButton && <Placeholder />}
      {showButton && (
        <div className="connect-wrap">
          <button className="connect" onClick={connect}>
            {status === 'connecting' || status === 'reconnecting' ? '接続中…（タップで選び直す）' : 'PCに接続'}
          </button>
        </div>
      )}
      {mode === 'none' && <div className="msg">Bluetooth / HTTP 非対応</div>}
      {mode && mode !== 'demo' && (
        <button
          className={`dot ${dot}`}
          onClick={dotClick}
          onPointerDown={dotDown}
          onPointerUp={dotUp}
          onPointerLeave={dotUp}
          onPointerCancel={dotUp}
          aria-label="status"
        />
      )}
    </div>
  )
}

/** アートなし: 空のジュエルケースに収まったディスク */
function Disc() {
  return (
    <svg viewBox="0 0 100 100" className="disc" aria-hidden="true">
      <rect width="100" height="100" fill="#1b1b1b" />
      <circle cx="50" cy="50" r="41" fill="#262626" />
      <circle cx="50" cy="50" r="40.5" fill="none" stroke="#333" strokeWidth=".5" />
      <circle cx="50" cy="50" r="14" fill="#1b1b1b" />
      <circle cx="50" cy="50" r="7.5" fill="#2e2e2e" />
      <circle cx="50" cy="50" r="2.6" fill="#000" />
    </svg>
  )
}

function Placeholder() {
  return (
    <main className="stage">
      <div className="set">
        <div className="cover">
          <Disc />
        </div>
      </div>
    </main>
  )
}

function Track({ meta, art, pending, color }: { meta: TrackMeta; art: string | null; pending: boolean; color: ObiColor }) {
  return (
    <main className="stage">
      <div className="set with-obi">
        <div className={`cover${pending ? ' pending' : ''}`}>
          {!art && <Disc />}
          <Fade className="cover-fade" src={art} render={(s) => <img src={s} alt="" className="cover-img" />} />
        </div>
        <Obi meta={meta} color={color} qr={showQr} />
      </div>
    </main>
  )
}
