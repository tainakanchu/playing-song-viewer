/**
 * 文字列が日本語フォントで描き切れるかの判定と、言語別のフォントスタック。
 * 日本語フォント（JIS 漢字の範囲）に無い漢字が混じると、その字だけ別フォントにフォールバックして
 * 1 行の中で書体が混ざるので、そういう文字列は丸ごと中国語フォントで描く。
 */

export const SERIF_JA = '"Noto Serif CJK JP", "Noto Serif JP", "Hiragino Mincho ProN", "Yu Mincho", "YuMincho", serif'
export const SANS_JA = '"Noto Sans CJK JP", "Noto Sans JP", "Hiragino Sans", "Yu Gothic", "YuGothic", sans-serif'
export const SERIF_ZH = '"Noto Serif CJK SC", "Noto Serif SC", "Songti SC", "STSong", "SimSun", serif'
export const SANS_ZH = '"Noto Sans CJK SC", "Noto Sans SC", "PingFang SC", "Microsoft YaHei", sans-serif'

export type TextLang = 'ja' | 'zh'

function isHan(cp: number): boolean {
  return (cp >= 0x3400 && cp <= 0x9fff) || (cp >= 0xf900 && cp <= 0xfaff) || (cp >= 0x20000 && cp <= 0x3ffff)
}

function isKana(cp: number): boolean {
  return (cp >= 0x3040 && cp <= 0x30ff) || (cp >= 0x31f0 && cp <= 0x31ff) || (cp >= 0xff66 && cp <= 0xff9f)
}

/** Shift_JIS で表せる漢字の集合。null = 未構築、false = TextDecoder が shift_jis 非対応 */
let jis: Set<number> | false | null = null

function jisKanji(): Set<number> | false {
  if (jis !== null) return jis
  let dec: TextDecoder
  try {
    dec = new TextDecoder('shift_jis', { fatal: false })
  } catch {
    return (jis = false)
  }
  const leads: number[] = []
  for (let b = 0x81; b <= 0x9f; b++) leads.push(b)
  for (let b = 0xe0; b <= 0xfc; b++) leads.push(b)
  const trails: number[] = []
  for (let b = 0x40; b <= 0x7e; b++) trails.push(b)
  for (let b = 0x80; b <= 0xfc; b++) trails.push(b)
  const bytes = new Uint8Array(leads.length * trails.length * 2)
  let i = 0
  for (const l of leads) {
    for (const t of trails) {
      bytes[i++] = l
      bytes[i++] = t
    }
  }
  const set = new Set<number>()
  for (const ch of dec.decode(bytes)) {
    const cp = ch.codePointAt(0)!
    if (isHan(cp)) set.add(cp)
  }
  // 漢字が 1 つも取れない＝実質非対応とみなして安全側（常に ja）に倒す
  return (jis = set.size > 0 ? set : false)
}

/** 日本語フォントに無い漢字を含み、かつ仮名を含まなければ 'zh' */
export function textLang(s: string): TextLang {
  let foreign = false
  for (const ch of s) {
    const cp = ch.codePointAt(0)!
    if (isKana(cp)) return 'ja'
    if (!foreign && isHan(cp)) {
      const set = jisKanji()
      if (set === false) return 'ja'
      if (!set.has(cp)) foreign = true
    }
  }
  return foreign ? 'zh' : 'ja'
}

/** HTML / canvas の lang 属性に入れる値 */
export function htmlLang(l: TextLang): string {
  return l === 'zh' ? 'zh-Hans' : 'ja'
}
