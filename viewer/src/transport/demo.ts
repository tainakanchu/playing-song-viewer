import type { Transport, TransportHandlers } from '../types'

const TRACKS = [
  { title: '夜に駆ける', artist: 'YOASOBI', album: 'THE BOOK', genre: 'J-Pop', bpm: 130 },
  { title: 'Plastic Love', artist: '竹内まりや', album: 'VARIETY', genre: 'City Pop', bpm: 105 },
  { title: 'Strobe (Original Mix) - extended club version with a very long title', artist: 'deadmau5', album: 'For Lack of a Better Name', genre: 'Progressive House', bpm: 128 },
  { title: 'ぼくらが旅に出る理由（夜明けのダンスフロアで聴くための長尺エクステンデッド・ミックス）', artist: '小沢健二', album: '', genre: 'J-Pop', bpm: 122 },
  { title: 'ライディーン', artist: 'YELLOW MAGIC ORCHESTRA', album: '', genre: 'Techno Pop', bpm: 138 },
  { title: 'No Artwork Track', artist: 'Unknown', album: '', genre: '', bpm: null },
]

/** 印刷物っぽい粒状ノイズ */
function grain(g: CanvasRenderingContext2D, amount: number) {
  const d = g.getImageData(0, 0, 600, 600)
  let seed = 7
  for (let i = 0; i < d.data.length; i += 4) {
    seed = (seed * 16807) % 2147483647
    const n = ((seed / 2147483647) - 0.5) * amount
    d.data[i] += n
    d.data[i + 1] += n
    d.data[i + 2] += n
  }
  g.putImageData(d, 0, 0)
}

const SERIF = '"Noto Serif CJK JP","Yu Mincho",serif'
const SANS = '"Noto Sans CJK JP","Yu Gothic",sans-serif'

/** デモ用の架空ジャケット（ベタ塗り・タイポ・幾何柄。グラデーションは使わない） */
const COVERS: ((g: CanvasRenderingContext2D) => void)[] = [
  // タイポグラフィ: 紺地に白の大きな名前
  (g) => {
    g.fillStyle = '#1d2840'
    g.fillRect(0, 0, 600, 600)
    g.fillStyle = '#f3f1ec'
    g.font = `900 150px ${SANS}`
    g.fillText('YOA', 36, 330)
    g.fillText('SOBI', 36, 480)
    g.font = `700 34px ${SERIF}`
    g.fillText('THE BOOK', 40, 560)
    g.fillStyle = '#e0b43a'
    g.fillRect(470, 40, 90, 90)
    grain(g, 18)
  },
  // 写真風: 夜の海と月（ベタの帯と円＋粒子）
  (g) => {
    g.fillStyle = '#2f3b48'
    g.fillRect(0, 0, 600, 600)
    g.fillStyle = '#4a5866'
    g.fillRect(0, 0, 600, 330)
    g.fillStyle = '#e9dcc0'
    g.beginPath()
    g.arc(410, 190, 62, 0, Math.PI * 2)
    g.fill()
    g.fillStyle = '#1e2731'
    g.fillRect(0, 330, 600, 270)
    g.fillStyle = 'rgba(233,220,192,.5)'
    for (let y = 345; y < 600; y += 14) g.fillRect(390 - (y - 330) / 6, y, 40 + (y - 330) / 3, 3)
    g.fillStyle = '#f2efe8'
    g.font = `500 30px ${SERIF}`
    g.fillText('Mariya Takeuchi', 40, 70)
    grain(g, 46)
  },
  // 幾何柄: 黒地に同心円と赤い帯
  (g) => {
    g.fillStyle = '#121212'
    g.fillRect(0, 0, 600, 600)
    g.strokeStyle = '#d9d6cf'
    g.lineWidth = 9
    for (let r = 40; r < 420; r += 34) {
      g.beginPath()
      g.arc(300, 300, r, 0, Math.PI * 2)
      g.stroke()
    }
    g.fillStyle = '#c4313a'
    g.fillRect(0, 268, 600, 64)
    g.fillStyle = '#121212'
    g.font = `700 40px ${SANS}`
    g.fillText('deadmau5', 40, 314)
    grain(g, 14)
  },
  // 和文タイポ: 黄色地に縦組みの黒明朝
  (g) => {
    g.fillStyle = '#e6c440'
    g.fillRect(0, 0, 600, 600)
    g.fillStyle = '#141414'
    g.font = `900 92px ${SERIF}`
    const cols = ['ぼくらが', '旅に出る', '理由']
    cols.forEach((col, ci) => [...col].forEach((ch, i) => g.fillText(ch, 450 - ci * 120, 120 + i * 98)))
    g.font = `700 30px ${SANS}`
    g.fillText('小沢健二', 40, 560)
    grain(g, 22)
  },
  // 幾何柄: 赤地に黒い格子
  (g) => {
    g.fillStyle = '#b3272c'
    g.fillRect(0, 0, 600, 600)
    g.fillStyle = '#151515'
    for (let y = 0; y < 4; y++) for (let x = 0; x < 4; x++) if ((x + y) % 2 === 0) g.fillRect(60 + x * 120, 60 + y * 120, 120, 120)
    g.fillStyle = '#f0ede6'
    g.font = `900 46px ${SANS}`
    g.fillText('RYDEEN', 60, 580)
    grain(g, 16)
  },
]

function makeArt(i: number): Promise<Blob | null> {
  const c = document.createElement('canvas')
  c.width = c.height = 600
  const g = c.getContext('2d')!
  COVERS[i % COVERS.length](g)
  return new Promise((r) => c.toBlob((b) => r(b), 'image/jpeg', 0.88))
}

export class DemoTransport implements Transport {
  kind = 'demo' as const
  needsGesture = false
  private timer = 0
  private i = 0
  private seq = 0
  constructor(private h: TransportHandlers) {}

  start() {
    this.h.onStatus('connected')
    const tick = async () => {
      const i = this.i++ % TRACKS.length
      const t = TRACKS[i]
      const seq = ++this.seq
      const hasArt = i !== TRACKS.length - 1
      this.h.onMeta({ seq, ...t, bpm: t.bpm, hasArt })
      if (hasArt) {
        const blob = await makeArt(i)
        setTimeout(() => this.h.onArt(seq, blob), 500 + Math.random() * 3500) // 遅れて届くアートを再現（0.5〜4s）
      } else this.h.onArt(seq, null)
    }
    void tick()
    this.timer = window.setInterval(tick, 5000)
  }
  stop() {
    clearInterval(this.timer)
  }
}
