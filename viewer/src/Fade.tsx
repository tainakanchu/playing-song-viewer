import { useEffect, useRef, useState } from 'react'

interface Layer {
  key: number
  src: string | null
}

/** src が変わるたびに新レイヤーをフェードインし、古いレイヤーを後で消す */
export function Fade({ src, className, render }: { src: string | null; className?: string; render: (src: string) => React.ReactNode }) {
  const [layers, setLayers] = useState<Layer[]>([{ key: 0, src }])
  const counter = useRef(0)
  useEffect(() => {
    setLayers((ls) => {
      if (ls[ls.length - 1].src === src) return ls
      return [...ls, { key: ++counter.current, src }]
    })
    const t = setTimeout(() => setLayers((ls) => ls.slice(-1)), 1200)
    return () => clearTimeout(t)
  }, [src])
  return (
    <div className={className}>
      {layers.map((l) =>
        l.src ? (
          <div key={l.key} className="fade-layer">
            {render(l.src)}
          </div>
        ) : null,
      )}
    </div>
  )
}
