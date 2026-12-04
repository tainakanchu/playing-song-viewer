import qrcode from 'qrcode-generator'
import type { ObiColor } from '../obiColor'
import type { TrackMeta } from '../types'
import { htmlLang, SANS_JA, SANS_ZH, SERIF_JA, SERIF_ZH, textLang } from '../script'

/** canvas に描く 2D の素材（帯・ディスク・ケース表面の映り込み） */

type Ctx = CanvasRenderingContext2D & { lang?: string; letterSpacing?: string }

function canvas(w: number, h: number): [HTMLCanvasElement, Ctx] {
  const c = document.createElement('canvas')
  c.width = w
  c.height = h
  const g = c.getContext('2d') as Ctx
  if (!g) throw new Error('2d context unavailable')
  if ('lang' in g) g.lang = 'ja'
  return [c, g]
}

// ---- 行分割（和文は 1 字単位、欧文は語単位。簡易な禁則つき） ----

const NO_START = new Set([...'、。，．,.・：；:;！？!?）)］]｝}」』】〉》〕ーぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ々〜～…‥'])
const NO_END = new Set([...'（(［[｛{「『【〈《〔'])

function isCJK(ch: string) {
  const c = ch.codePointAt(0)!
  return (c >= 0x2e80 && c <= 0x9fff) || (c >= 0xf900 && c <= 0xfaff) || (c >= 0xff00 && c <= 0xffef)
}

export function tokenize(s: string): string[] {
  const out: string[] = []
  let word = ''
  const flush = () => {
    if (word) out.push(word)
    word = ''
  }
  for (const ch of s) {
    if (ch === ' ' || ch === '　') {
      flush()
      if (out.length) out[out.length - 1] += ' '
    } else if (isCJK(ch)) {
      flush()
      const last = out[out.length - 1]
      if (NO_START.has(ch) && last && !last.endsWith(' ')) out[out.length - 1] += ch
      else out.push(ch)
    } else word += ch
  }
  flush()
  const merged: string[] = []
  let carry = ''
  for (const t of out) {
    if (NO_END.has(t.trim())) carry += t
    else {
      merged.push(carry + t)
      carry = ''
    }
  }
  if (carry) merged.push(carry)
  return merged
}

export function wrap(measure: (s: string) => number, tokens: string[], maxW: number): string[] {
  const lines: string[] = []
  let cur = ''
  for (let t of tokens) {
    if (measure((cur + t).trimEnd()) <= maxW) {
      cur += t
      continue
    }
    if (cur.trim()) lines.push(cur.trimEnd())
    cur = ''
    // 1 語で収まらない長い語は字で割る
    while (measure(t.trimEnd()) > maxW) {
      const chars = Array.from(t)
      let n = chars.length - 1
      while (n > 1 && measure(chars.slice(0, n).join('')) > maxW) n--
      lines.push(chars.slice(0, n).join(''))
      t = chars.slice(n).join('')
    }
    cur = t
  }
  if (cur.trim()) lines.push(cur.trimEnd())
  return lines
}

interface Fit {
  px: number
  lines: string[]
}

/** 箱に収まる最大の文字サイズ（maxLines 行まで）。最小でも溢れたら最終行を省略記号で切る */
function fit(g: Ctx, text: string, font: (px: number) => string, w: number, h: number, maxLines: number, lead: number, min: number, max: number): Fit {
  const tokens = tokenize(text)
  const tryPx = (px: number) => {
    g.font = font(px)
    const lines = wrap((s) => g.measureText(s).width, tokens, w)
    const ok = lines.length <= maxLines && px * (1 + (lines.length - 1) * lead) <= h
    return { ok, lines }
  }
  let hi = Math.max(min, max)
  let r = tryPx(hi)
  if (r.ok) return { px: hi, lines: r.lines }
  let lo = min
  for (let i = 0; i < 11; i++) {
    const mid = (lo + hi) / 2
    if (tryPx(mid).ok) lo = mid
    else hi = mid
  }
  const px = Math.floor(lo)
  r = tryPx(px)
  if (r.ok) return { px, lines: r.lines }
  // min でも溢れる: maxLines 行で打ち切り
  const lines = r.lines.slice(0, maxLines)
  let last = lines[lines.length - 1] ?? ''
  while (last && g.measureText(last + '…').width > w) last = Array.from(last).slice(0, -1).join('')
  lines[lines.length - 1] = last + '…'
  return { px, lines }
}

function grain(g: Ctx, w: number, h: number, amount: number) {
  const d = g.getImageData(0, 0, w, h)
  let seed = 11
  for (let i = 0; i < d.data.length; i += 4) {
    seed = (seed * 16807) % 2147483647
    const n = (seed / 2147483647 - 0.5) * amount
    d.data[i] += n
    d.data[i + 1] += n
    d.data[i + 2] += n
  }
  g.putImageData(d, 0, 0)
}

export function searchUrl(meta: TrackMeta) {
  return `https://www.google.com/search?q=${encodeURIComponent(`${meta.artist} ${meta.title}`.trim())}`
}

/**
 * 帯の表面（ケース正面の下端に掛かる横帯）。
 * 左に曲名（極太明朝・最大 2 行）とアーティスト（ゴシック）、右端にバーコードの位置で QR。
 */
export function paintObi(meta: TrackMeta, color: ObiColor, qr: boolean, aspect: number): HTMLCanvasElement {
  const CW = 1600
  const CH = Math.round(CW / aspect)
  const [c, g] = canvas(CW, CH)
  g.fillStyle = color.bg
  g.fillRect(0, 0, CW, CH)
  grain(g, CW, CH, 7)

  const padY = CH * 0.12
  const padX = CH * 0.14
  const innerH = CH - padY * 2
  const showQr = qr && !!meta.title
  const qrBox = showQr ? innerH : 0
  const textW = CW - padX * 2 - (showQr ? qrBox + padX * 0.9 : 0)

  const titleH = innerH * 0.66
  const artistH = innerH * 0.25
  g.fillStyle = color.fg
  g.textBaseline = 'middle'

  const titleLang = textLang(meta.title)
  const artistLang = textLang(meta.artist)
  const serifFamily = titleLang === 'zh' ? SERIF_ZH : SERIF_JA
  const sansFamily = artistLang === 'zh' ? SANS_ZH : SANS_JA
  const serif = (px: number) => `900 ${px}px ${serifFamily}`
  const sans = (px: number) => `700 ${px}px ${sansFamily}`
  if ('lang' in g) g.lang = htmlLang(titleLang)
  const title = fit(g, meta.title, serif, textW, titleH, 2, 1.1, 30, titleH * 0.86)
  g.font = serif(title.px)
  if ('letterSpacing' in g) g.letterSpacing = `${Math.round(title.px * 0.02)}px`
  title.lines.forEach((l, i) => g.fillText(l, padX, padY + title.px * (0.5 + i * 1.1)))

  const artistMax = Math.max(Math.min(artistH, title.px * 0.6), 26)
  if ('lang' in g) g.lang = htmlLang(artistLang)
  const artist = fit(g, meta.artist, sans, textW, artistH, 1, 1, 22, artistMax)
  g.font = sans(artist.px)
  if ('letterSpacing' in g) g.letterSpacing = `${Math.round(artist.px * 0.03)}px`
  if (artist.lines[0]) g.fillText(artist.lines[0], padX, CH - padY - artist.px * 0.5)

  if (showQr) {
    const q = qrcode(0, 'L')
    q.addData(searchUrl(meta))
    q.make()
    const n = q.getModuleCount()
    const quiet = 2
    const m = Math.floor(qrBox / (n + quiet * 2))
    const size = m * (n + quiet * 2)
    const x0 = Math.round(CW - padX - size)
    const y0 = Math.round(padY + (innerH - size) / 2)
    g.fillStyle = '#fff'
    g.fillRect(x0, y0, size, size)
    g.fillStyle = '#000'
    for (let r = 0; r < n; r++) for (let col = 0; col < n; col++) if (q.isDark(r, col)) g.fillRect(x0 + (col + quiet) * m, y0 + (r + quiet) * m, m, m)
  }
  return c
}

/** アートなし: トレイに収まった無地のディスク（ベタ塗りのみ） */
export function paintDisc(): HTMLCanvasElement {
  const S = 512
  const [c, g] = canvas(S, S)
  const o = S / 2
  const R = S / 2 - 3
  const circle = (r: number, fill: string) => {
    g.fillStyle = fill
    g.beginPath()
    g.arc(o, o, r, 0, Math.PI * 2)
    g.fill()
  }
  const ring = (r: number, stroke: string, w: number) => {
    g.strokeStyle = stroke
    g.lineWidth = w
    g.beginPath()
    g.arc(o, o, r, 0, Math.PI * 2)
    g.stroke()
  }
  g.fillStyle = '#0e0e0f'
  g.fillRect(0, 0, S, S)
  circle(R, '#4f5153')
  ring(R - 1, '#66686a', 2)
  circle(R * 0.39, '#45474a')
  ring(R * 0.33, '#56585a', 3)
  circle(R * 0.25, '#3b3d40')
  circle(R * 0.125, '#161617')
  // トレイのロゼット（ハブの爪）
  g.fillStyle = '#242426'
  for (let i = 0; i < 12; i++) {
    g.save()
    g.translate(o, o)
    g.rotate((i / 12) * Math.PI * 2)
    g.fillRect(-R * 0.012, R * 0.05, R * 0.024, R * 0.06)
    g.restore()
  }
  circle(R * 0.04, '#0a0a0a')
  return c
}

/** ケース前面の映り込み: 斜め上から差す窓のような光の帯（白・アルファ） */
export function paintGloss(): HTMLCanvasElement {
  const S = 512
  const [c, g] = canvas(S, S)
  g.save()
  g.beginPath()
  g.rect(10, 10, S - 20, S - 20)
  g.clip()
  g.translate(S / 2, S / 2)
  g.rotate((-24 * Math.PI) / 180)
  const band = (y0: number, y1: number, a: number, softTop: number, softBottom: number) => {
    const gr = g.createLinearGradient(0, y0, 0, y1)
    gr.addColorStop(0, 'rgba(255,255,255,0)')
    gr.addColorStop(softTop, `rgba(255,255,255,${a})`)
    gr.addColorStop(1 - softBottom, `rgba(255,255,255,${a})`)
    gr.addColorStop(1, 'rgba(255,255,255,0)')
    g.fillStyle = gr
    g.fillRect(-S, y0, S * 2, y1 - y0)
  }
  // 太い帯（上端はくっきり、下に向けて抜ける）と細い帯
  band(-300, -170, 0.9, 0.04, 0.55)
  band(-150, -140, 0.3, 0.25, 0.25)
  g.restore()
  return c
}
