import { Component, lazy, Suspense, useCallback, useEffect, useReducer, useRef, useState, type ReactNode } from 'react'
import { Fade } from './Fade'
import { Obi } from './Obi'
import { PAPER, prepareArt, type ObiColor, type PreparedArt } from './obiColor'
import { acceptsArt, displayReducer, initialDisplayState, waitingSeq, type DisplayAction } from './displayState'
import { useScreen } from './useScreen'
import { loadConfig } from './config'
import { BleTransport } from './transport/ble'
import { HttpTransport, probeHttp } from './transport/http'
import { DemoTransport } from './transport/demo'
import type { ConnStatus, TrackMeta, Transport } from './types'

const params = new URLSearchParams(location.search)
const cfg = loadConfig()
const showQr = cfg.qr
// 3D 表示は ?style=case のときだけ読み込む（three.js を既定の平面表示に載せない）
const CaseView = lazy(() => import('./case3d/CaseView'))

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
  // WebGL が使えなければ自動で平面表示へ
  const [use3d, setUse3d] = useState(cfg.style === 'case')
  const to2d = useCallback(() => setUse3d(false), [])
  const [state, dispatch] = useReducer(displayReducer<PreparedArt>, undefined, initialDisplayState<PreparedArt>)
  const stateRef = useRef(state)
  const transport = useRef<Transport | null>(null)

  // reducer は純粋なので、同じ action を ref 側にも即時適用して transport コールバックから最新状態を読めるようにする
  const send = useCallback((a: DisplayAction<PreparedArt>) => {
    stateRef.current = displayReducer(stateRef.current, a)
    dispatch(a)
  }, [])

  const meta = state.shown
  const art = state.shownArt?.url ?? null
  const color = state.shownArt?.color ?? PAPER
  const artPending = state.pendingSeq >= 0

  // 表示から外れたアートの objectURL は crossfade が終わってから解放
  const prevUrl = useRef<string | null>(null)
  useEffect(() => {
    const old = prevUrl.current
    prevUrl.current = art
    if (old && old !== art) setTimeout(() => URL.revokeObjectURL(old), 2500)
  }, [art])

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
      onMeta: (m: TrackMeta) => send({ type: 'meta', meta: m, hold: cfg.hold }),
      onArt: (seq: number, blob: Blob | null) => {
        if (!acceptsArt(stateRef.current, seq)) return
        if (!blob) return send({ type: 'art', seq, art: null })
        // 切替フレームで何も待たないよう、先にデコードと帯色算出を済ませる
        void prepareArt(blob).then((p) => {
          if (!acceptsArt(stateRef.current, seq)) {
            if (p) URL.revokeObjectURL(p.url)
            return
          }
          send({ type: 'art', seq, art: p })
        })
      },
    }
    const t: Transport = mode === 'ble' ? new BleTransport(handlers, cfg.any) : mode === 'http' ? new HttpTransport(handlers) : new DemoTransport(handlers)
    transport.current = t
    void t.start()
    return () => t.stop()
  }, [mode, send])

  // incoming を待つのは hold ms まで。過ぎたらプレースホルダーで切り替える
  const staged = state.incoming !== null
  useEffect(() => {
    if (!staged) return
    const epoch = stateRef.current.epoch
    const t = setTimeout(() => send({ type: 'timeout', epoch }), cfg.hold)
    return () => clearTimeout(t)
  }, [staged, state.epoch, send])

  // アートが来ない場合: 6s で再送要求、20s で諦める（切替済みのプレースホルダーはそのまま）
  const waiting = waitingSeq(state)
  useEffect(() => {
    if (waiting < 0) return
    const t1 = setTimeout(() => void transport.current?.resend?.(), 6000)
    const t2 = setTimeout(() => send({ type: 'giveup', seq: waiting }), 20000)
    return () => {
      clearTimeout(t1)
      clearTimeout(t2)
    }
  }, [waiting, send])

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

  const showButton = mode === 'ble' && status !== 'connected' && !meta
  const dot = status === 'connected' ? 'ok' : status === 'idle' ? 'off' : 'warn'

  return (
    <div className="root" style={{ backgroundColor: color.ground }}>
      {use3d ? (
        (meta || !showButton) && (
          <Guard3d onError={to2d}>
            <Suspense fallback={null}>
              <CaseView meta={meta} art={state.shownArt} qr={showQr} onFail={to2d} />
              {meta && (
                <h1 className="sr-only" lang="ja">
                  {meta.title} / {meta.artist}
                </h1>
              )}
            </Suspense>
          </Guard3d>
        )
      ) : (
        <>
          <Fade className="bg" src={art} render={(s) => <img src={s} alt="" className="bg-img" />} />
          {meta ? <Track meta={meta} art={art} pending={artPending} color={color} /> : !showButton && <Placeholder />}
        </>
      )}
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

/** 3D 表示のチャンク読込失敗（オフラインで未キャッシュ等）や描画エラーを捕まえて平面表示に戻す */
class Guard3d extends Component<{ onError: () => void; children: ReactNode }, { failed: boolean }> {
  state = { failed: false }
  static getDerivedStateFromError() {
    return { failed: true }
  }
  componentDidCatch() {
    this.props.onError()
  }
  render() {
    return this.state.failed ? null : this.props.children
  }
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
