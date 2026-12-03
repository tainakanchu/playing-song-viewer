import { useEffect, useRef, useState } from 'react'
import type { PreparedArt } from '../obiColor'
import type { TrackMeta } from '../types'
import { CaseScene, type CaseInput } from './scene'

interface Props {
  meta: TrackMeta | null
  art: PreparedArt | null
  qr: boolean
  /** WebGL が使えない・失われて戻らない: 平面表示へ戻す */
  onFail(): void
}

/** 3D のジュエルケース表示。WebGL の生成に失敗したら onFail */
export default function CaseView({ meta, art, qr, onFail }: Props) {
  const host = useRef<HTMLDivElement>(null)
  const scene = useRef<CaseScene | null>(null)
  const input = useRef<CaseInput>({ meta, art, qr })
  input.current = { meta, art, qr }
  const fail = useRef(onFail)
  fail.current = onFail
  // コンテキスト復帰のたびに作り直す世代
  const [gen, setGen] = useState(0)
  const losses = useRef(0)

  useEffect(() => {
    let lostTimer = 0
    let lost = false
    // 3 秒戻らなければ諦めて平面表示。裏に回っている間は待ち、表に戻ってから改めて 3 秒数える
    const arm = () => {
      clearTimeout(lostTimer)
      lostTimer = window.setTimeout(() => {
        if (document.hidden) return
        fail.current()
      }, 3000)
    }
    const onVis = () => {
      if (lost && !document.hidden) arm()
    }
    document.addEventListener('visibilitychange', onVis)
    let s: CaseScene
    try {
      s = new CaseScene(host.current!, {
        onLost: () => {
          losses.current++
          lost = true
          // 何度も失われるなら諦めて平面表示
          if (losses.current > 3) return fail.current()
          arm()
        },
        onRestored: () => {
          lost = false
          clearTimeout(lostTimer)
          setGen((g) => g + 1)
        },
        onError: () => fail.current(),
      })
    } catch {
      document.removeEventListener('visibilitychange', onVis)
      fail.current()
      return
    }
    scene.current = s
    void s.show(input.current)
    return () => {
      document.removeEventListener('visibilitychange', onVis)
      clearTimeout(lostTimer)
      s.dispose()
      scene.current = null
    }
  }, [gen])

  useEffect(() => {
    void scene.current?.show({ meta, art, qr })
  }, [meta, art, qr])

  return <div className="case3d" ref={host} aria-hidden="true" />
}
