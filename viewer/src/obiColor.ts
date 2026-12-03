import { useEffect, useState } from 'react'

export interface ObiColor {
  bg: string
  fg: string
  /** 画面の地色: 帯と同じ色相のごく暗い色 */
  ground: string
}

/** アートなし時の帯: 少し青みに寄せた白い紙 */
export const PAPER: ObiColor = { bg: '#e6e5e1', fg: '#151515', ground: '#000' }

const INK_DARK = '#151515'
const INK_LIGHT = '#f0eee9'

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  r /= 255
  g /= 255
  b /= 255
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const l = (max + min) / 2
  if (max === min) return [0, 0, l]
  const d = max - min
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min)
  let h = max === r ? (g - b) / d + (g < b ? 6 : 0) : max === g ? (b - r) / d + 2 : (r - g) / d + 4
  h *= 60
  return [h, s, l]
}

function hslToRgb(h: number, s: number, l: number): [number, number, number] {
  const k = (n: number) => (n + h / 30) % 12
  const a = s * Math.min(l, 1 - l)
  const f = (n: number) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)))
  return [f(0) * 255, f(8) * 255, f(4) * 255]
}

function luminance([r, g, b]: [number, number, number]) {
  const c = (v: number) => {
    v /= 255
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * c(r) + 0.7152 * c(g) + 0.0722 * c(b)
}

/**
 * ジャケットの支配色（彩度で重み付けした色相ヒストグラムの最頻ビン）で染めた帯の色。
 * 明度はジャケット全体の明暗の逆に振り、帯がジャケットから浮いて見えるようにする。
 */
export function obiColorFromPixels(data: Uint8ClampedArray): ObiColor {
  const BINS = 12
  const w = new Array<number>(BINS).fill(0)
  const sr = new Array<number>(BINS).fill(0)
  const sg = new Array<number>(BINS).fill(0)
  const sb = new Array<number>(BINS).fill(0)
  let lSum = 0
  let n = 0
  let chromaTotal = 0
  for (let i = 0; i < data.length; i += 4) {
    const r = data[i]
    const g = data[i + 1]
    const b = data[i + 2]
    const [h, s, l] = rgbToHsl(r, g, b)
    lSum += luminance([r, g, b])
    n++
    const chroma = s * (1 - Math.abs(2 * l - 1))
    chromaTotal += chroma
    const bin = Math.floor(h / (360 / BINS)) % BINS
    w[bin] += chroma
    sr[bin] += r * chroma
    sg[bin] += g * chroma
    sb[bin] += b * chroma
  }
  // 暗いジャケットには明るい帯、明るいジャケットには暗い帯（相対輝度の平均で判定）
  const avgY = n ? lSum / n : 0.5
  const targetL = avgY < 0.36 ? 0.74 : 0.22
  let h = 40
  let s = 0.04 // ほぼ無彩色のジャケット
  if (chromaTotal / Math.max(n, 1) >= 0.04) {
    const best = w.indexOf(Math.max(...w))
    ;[h, s] = rgbToHsl(sr[best] / w[best], sg[best] / w[best], sb[best] / w[best])
  }
  const rgb = hslToRgb(h, Math.min(s, targetL > 0.5 ? 0.34 : 0.42), targetL)
  const fg = luminance(rgb) > 0.18 ? INK_DARK : INK_LIGHT
  const css = (c: [number, number, number]) => `rgb(${c.map(Math.round).join(' ')})`
  return { bg: css(rgb), fg, ground: css(hslToRgb(h, Math.min(s, 0.3), 0.07)) }
}

/** 画像をデコード済みの状態にする（decode() が使えなければ onload） */
export async function loadImage(src: string): Promise<HTMLImageElement> {
  const img = new Image()
  img.src = src
  try {
    await img.decode()
  } catch {
    await new Promise<void>((ok, ng) => {
      if (img.complete) return img.naturalWidth > 0 ? ok() : ng(new Error('art load failed'))
      img.onload = () => ok()
      img.onerror = () => ng(new Error('art load failed'))
    })
  }
  return img
}

export interface PreparedArt {
  url: string
  color: ObiColor
}

/** 切替前にデコードと帯色の算出を済ませる。失敗したら null（アートなし扱い） */
export async function prepareArt(blob: Blob): Promise<PreparedArt | null> {
  const url = URL.createObjectURL(blob)
  try {
    const img = await loadImage(url)
    return { url, color: sampleImage(img) }
  } catch {
    URL.revokeObjectURL(url)
    return null
  }
}

async function sample(src: string): Promise<ObiColor> {
  return sampleImage(await loadImage(src))
}

function sampleImage(img: HTMLImageElement): ObiColor {
  const S = 32
  const c = document.createElement('canvas')
  c.width = c.height = S
  const g = c.getContext('2d', { willReadFrequently: true })
  if (!g) return PAPER
  g.drawImage(img, 0, 0, S, S)
  return obiColorFromPixels(g.getImageData(0, 0, S, S).data)
}

/** アート URL から帯の色を決める。アートなしは紙の色 */
export function useObiColor(art: string | null): ObiColor {
  const [color, setColor] = useState<ObiColor>(PAPER)
  useEffect(() => {
    if (!art) {
      setColor(PAPER)
      return
    }
    let dead = false
    sample(art)
      .then((c) => !dead && setColor(c))
      .catch(() => !dead && setColor(PAPER))
    return () => {
      dead = true
    }
  }, [art])
  return color
}
