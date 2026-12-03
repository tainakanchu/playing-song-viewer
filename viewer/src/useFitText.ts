import { useLayoutEffect, useRef } from 'react'

interface FitOptions {
  /** 最大サイズ = 箱の交差方向の長さ（縦書きなら幅・横書きなら高さ）× ratio */
  ratio: number
  min: number
  max: number
  /** 決まったサイズ(px)を受け取る */
  onFit?: (px: number) => void
}

/**
 * 箱（サイズは親レイアウトで固定）に収まる最大のフォントサイズを二分探索で決める。
 * 省略記号ではなく縮小で長いタイトルを収める。min でも溢れる分は overflow:hidden で切る。
 */
export function useFitText<T extends HTMLElement>(text: string, { ratio, min, max, onFit }: FitOptions) {
  const ref = useRef<T>(null)
  const cb = useRef(onFit)
  cb.current = onFit
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    const fits = (px: number) => {
      el.style.fontSize = `${px}px`
      return el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1
    }
    const fit = () => {
      if (!el.clientWidth || !el.clientHeight) return
      const vertical = getComputedStyle(el).writingMode.startsWith('vertical')
      const cross = vertical ? el.clientWidth : el.clientHeight
      let hi = Math.max(min, Math.min(max, cross * ratio))
      let lo = min
      if (fits(hi)) return void cb.current?.(hi)
      for (let i = 0; i < 9; i++) {
        const mid = (lo + hi) / 2
        if (fits(mid)) lo = mid
        else hi = mid
      }
      el.style.fontSize = `${Math.floor(lo)}px`
      cb.current?.(Math.floor(lo))
    }
    fit()
    const ro = new ResizeObserver(fit)
    ro.observe(el)
    return () => ro.disconnect()
  }, [text, ratio, min, max])
  return ref
}
