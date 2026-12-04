import { describe, expect, it } from 'vitest'
import { textLang } from './script'

const hasSjis = (() => {
  try {
    return new TextDecoder('shift_jis').decode(new Uint8Array([0x88, 0x9f])) === '亜'
  } catch {
    return false
  }
})()

describe.skipIf(!hasSjis)('textLang', () => {
  it('JIS 漢字だけなら ja', () => {
    expect(textLang('特別的空間')).toBe('ja')
  })
  it('簡体字を含めば zh', () => {
    expect(textLang('我们的爱')).toBe('zh')
    expect(textLang('这是什么')).toBe('zh')
  })
  it('仮名を含めば ja', () => {
    expect(textLang('夜に駆ける')).toBe('ja')
    expect(textLang('我们のうた')).toBe('ja')
  })
  it('漢字を含まなければ ja', () => {
    expect(textLang('Hello')).toBe('ja')
    expect(textLang('')).toBe('ja')
  })
  it('繁体字: JIS にある字だけなら ja、無い字があれば zh', () => {
    expect(textLang('鐘奕安 Feat. 陳嫻靜')).toBe('ja')
  })
})
