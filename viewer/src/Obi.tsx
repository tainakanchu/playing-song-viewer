import { useEffect, useMemo, useRef, useState } from 'react'
import QRCode from 'react-qr-code'
import { useFitText } from './useFitText'
import { htmlLang, textLang } from './script'
import type { ObiColor } from './obiColor'
import type { TrackMeta } from './types'

interface Layer {
  key: number
  meta: TrackMeta
}

/**
 * 帯。曲が変わると新しい帯が帯の長手方向に差し込まれ、古い帯はその下に残ってから消える。
 * 横画面ではジャケット左端に掛かる縦帯、縦画面ではジャケット下端に掛かる横帯（CSS で切替）。
 */
export function Obi({ meta, color, qr }: { meta: TrackMeta; color: ObiColor; qr: boolean }) {
  const [layers, setLayers] = useState<Layer[]>([{ key: 0, meta }])
  const counter = useRef(0)
  useEffect(() => {
    setLayers((ls) => {
      const top = ls[ls.length - 1]
      if (top.meta === meta) return ls
      // 同じ曲（曲名・アーティストが同じ）なら seq が変わっても差し替えるだけで帯は動かさない
      if (top.meta.title === meta.title && top.meta.artist === meta.artist) return [...ls.slice(0, -1), { key: top.key, meta }]
      return [...ls, { key: ++counter.current, meta }]
    })
    const t = setTimeout(() => setLayers((ls) => ls.slice(-1)), 1000)
    return () => clearTimeout(t)
  }, [meta])

  return (
    <div className="obi-slot" style={{ '--obi-bg': color.bg, '--obi-fg': color.fg } as React.CSSProperties}>
      {layers.map((l, i) => (
        <ObiFace key={l.key} meta={l.meta} qr={qr} enter={i === layers.length - 1 && layers.length > 1} />
      ))}
    </div>
  )
}

function ObiFace({ meta, qr, enter }: { meta: TrackMeta; qr: boolean; enter: boolean }) {
  // アーティストは曲名より小さく（基本は曲名の 6 割、曲名が長く縮んだときも読める大きさは残す）
  const [titlePx, setTitlePx] = useState(120)
  const title = useFitText<HTMLHeadingElement>(meta.title, { ratio: 0.86, min: 13, max: 120, onFit: setTitlePx })
  const artist = useFitText<HTMLParagraphElement>(meta.artist, { ratio: 0.8, min: 11, max: Math.min(44, Math.max(Math.round(titlePx * 0.62), 20)) })
  const url = useMemo(
    () => `https://www.google.com/search?q=${encodeURIComponent(`${meta.artist} ${meta.title}`.trim())}`,
    [meta.artist, meta.title],
  )
  const showQr = qr && !!meta.title
  return (
    <div className={`obi${enter ? ' enter' : ''}${showQr ? ' has-qr' : ''}`}>
      <h1 className="obi-title" ref={title} lang={htmlLang(textLang(meta.title))}>
        {meta.title}
      </h1>
      <p className="obi-artist" ref={artist} lang={htmlLang(textLang(meta.artist))}>
        {meta.artist}
      </p>
      {showQr && (
        <div className="obi-code">
          <QRCode value={url} size={256} level="L" bgColor="#fff" fgColor="#000" style={{ width: '100%', height: '100%', display: 'block' }} />
        </div>
      )}
    </div>
  )
}
