import {
  BoxGeometry,
  CanvasTexture,
  Color,
  CylinderGeometry,
  AdditiveBlending,
  Group,
  HemisphereLight,
  Mesh,
  MeshBasicMaterial,
  MeshStandardMaterial,
  NoToneMapping,
  PerspectiveCamera,
  PlaneGeometry,
  Scene,
  ShaderMaterial,
  SpotLight,
  SRGBColorSpace,
  Texture,
  WebGLRenderer,
  type BufferGeometry,
  type Material,
} from 'three'
import { loadImage, PAPER, type ObiColor, type PreparedArt } from '../obiColor'
import { sameTrack } from '../displayState'
import type { TrackMeta } from '../types'
import { paintDisc, paintGloss, paintObi } from './paint'

/*
 * 帯つき CD ジュエルケースを 1 枚、ブースに立てて見せる。単位は mm。
 * 曲替わりは「箱漁り」: 手前のケースが前に倒れて落ち、後ろに控えていた次のケースが起き上がる。
 */

const DEG = Math.PI / 180
const W = 142 // ケース幅（ヒンジ込み）
const H = 125
const D = 10.4
const LID = 1.8 // 前蓋の厚み
const HINGE = 6.5 // 左端のヒンジ帯
const J = 120 // ジャケット
const JX = -W / 2 + HINGE + (W - HINGE) / 2 // ジャケット中心（ヒンジ帯の右側の中央）
const ZF = D / 2 // 前面
const OBI_H = H * 0.34
const OBI_W = W + 0.6
const PAPER_T = 0.25
const LIFT = PAPER_T + 0.05 // 帯の紙の上に立っている

const YAW = 7 * DEG // 静止時: ヒンジ側がわずかに見える角度
const ELEV = 4 * DEG // カメラの見下ろし
const FOV = 22

const DIG_MS = 980
const FADE_MS = 600

export interface CaseInput {
  meta: TrackMeta | null
  art: PreparedArt | null
  qr: boolean
}

export interface SceneEvents {
  onLost(): void
  onRestored(): void
  /** 想定外の失敗（平面表示に戻す） */
  onError(): void
}

const clamp01 = (x: number) => Math.min(1, Math.max(0, x))
const easeOutCubic = (x: number) => 1 - (1 - x) ** 3
const easeOutBack = (x: number) => {
  const s = 1.3
  return 1 + (s + 1) * (x - 1) ** 3 + s * (x - 1) ** 2
}
const smooth = (a: number, b: number, x: number) => {
  const t = clamp01((x - a) / (b - a))
  return t * t * (3 - 2 * t)
}

function cssColor(s: string): Color {
  const m = s.match(/[\d.]+/g)
  if (s.startsWith('rgb') && m && m.length >= 3) return new Color().setRGB(+m[0] / 255, +m[1] / 255, +m[2] / 255, SRGBColorSpace)
  return new Color(s)
}

/** 全ケースで共有するジオメトリと静的テクスチャ */
class Kit {
  readonly geo: Record<string, BufferGeometry>
  readonly disc: Texture
  readonly gloss: Texture
  constructor(readonly aniso: number) {
    this.geo = {
      tray: new BoxGeometry(W - 1, H - 1, D - LID - 0.9),
      back: new BoxGeometry(W, H, 0.6),
      lid: new BoxGeometry(W, H, LID),
      face: new PlaneGeometry(W, H),
      jacket: new PlaneGeometry(J, J),
      fold: new BoxGeometry(0.7, H - 1, 0.35),
      knuckle: new CylinderGeometry(2, 2, 12, 14),
      tab: new BoxGeometry(3, 7, 0.6),
      obiFront: new BoxGeometry(OBI_W, OBI_H + PAPER_T, PAPER_T),
      obiFace: new PlaneGeometry(OBI_W, OBI_H + PAPER_T),
      obiBottom: new BoxGeometry(OBI_W, PAPER_T, D + PAPER_T * 2 + 0.3),
    }
    this.disc = this.tex(paintDisc())
    this.gloss = this.tex(paintGloss())
  }
  tex(c: HTMLCanvasElement) {
    const t = new CanvasTexture(c)
    t.colorSpace = SRGBColorSpace
    t.anisotropy = this.aniso
    return t
  }
  dispose() {
    Object.values(this.geo).forEach((g) => g.dispose())
    this.disc.dispose()
    this.gloss.dispose()
  }
}

type Mat = MeshStandardMaterial | MeshBasicMaterial

/** 曲ごとのテクスチャ（アート・帯）を破棄し、元の canvas のメモリも返す */
function release(t: Texture) {
  const c = t.image
  t.dispose()
  if (c instanceof HTMLCanvasElement) {
    c.width = 0
    c.height = 0
  }
}

/** 同じ位置に重ねた 2 枚の面。新しいテクスチャを手前の面でフェードインして差し替える */
class Swap {
  readonly a: Mesh<BufferGeometry, MeshStandardMaterial>
  readonly b: Mesh<BufferGeometry, MeshStandardMaterial>
  private anim: { tex: Texture | null; t0: number } | null = null
  constructor(geo: BufferGeometry, mats: [MeshStandardMaterial, MeshStandardMaterial], z: number, tex: Texture | null) {
    this.a = new Mesh(geo, mats[0])
    this.b = new Mesh(geo, mats[1])
    this.a.position.z = z
    this.b.position.z = z + 0.04
    this.b.visible = false
    this.setMap(this.a, tex)
  }
  private setMap(m: Mesh<BufferGeometry, MeshStandardMaterial>, tex: Texture | null) {
    m.material.map = tex
    m.material.needsUpdate = true
    m.visible = !!tex
  }
  get busy() {
    return !!this.anim
  }
  set(tex: Texture | null, now: number, fade: boolean) {
    this.finish()
    if (!fade || (!tex && !this.a.material.map)) {
      const old = this.a.material.map
      this.setMap(this.a, tex)
      if (old && old !== tex) release(old)
      return
    }
    this.anim = { tex, t0: now }
    if (tex) {
      this.setMap(this.b, tex)
      this.b.material.transparent = true
      this.b.material.opacity = 0
      this.b.material.needsUpdate = true
    } else {
      this.a.material.transparent = true
      this.a.material.needsUpdate = true
    }
  }
  update(now: number) {
    if (!this.anim) return
    const k = clamp01((now - this.anim.t0) / FADE_MS)
    if (this.anim.tex) this.b.material.opacity = k
    else this.a.material.opacity = 1 - k
    if (k >= 1) this.finish()
  }
  finish() {
    const an = this.anim
    if (!an) return
    this.anim = null
    const old = this.a.material.map
    this.setMap(this.a, an.tex)
    this.a.material.transparent = false
    this.a.material.opacity = 1
    this.a.material.needsUpdate = true
    this.b.material.map = null
    this.b.material.transparent = false
    this.b.material.needsUpdate = true
    this.b.visible = false
    if (old && old !== an.tex) release(old)
  }
  dispose() {
    this.finish()
    const t = this.a.material.map
    if (t) release(t)
  }
}

/** ケース 1 枚。pivot は前面下端（倒れるときの支点） */
class CaseInstance {
  readonly pivot = new Group()
  private readonly body = new Group()
  private readonly mats: Mat[] = []
  private readonly jacket: Swap
  private readonly obiFace: Swap
  private readonly obi = new Group()
  private readonly paper: MeshStandardMaterial
  private readonly gloss: Texture
  private readonly disc: Mesh
  private opacity = 1
  /** 前に倒れる角度（+ で上端が手前へ） */
  tip = 0
  /** 奥行きのずれ（- で奥） */
  z = 0
  shade = 1

  constructor(
    kit: Kit,
    public meta: TrackMeta | null,
    public artUrl: string | null,
    art: Texture | null,
    public obiSig: string,
    obiTex: Texture | null,
    color: ObiColor,
  ) {
    const g = kit.geo
    const std = (p: ConstructorParameters<typeof MeshStandardMaterial>[0]) => this.track(new MeshStandardMaterial(p))
    const tray = std({ color: 0x141516, roughness: 0.38 })
    const edge = std({ color: 0xc9d0ce, roughness: 0.18, transparent: true, opacity: 0.5, depthWrite: false })
    const clear = std({ color: 0xe8eeee, roughness: 0.08, transparent: true, opacity: 0.06, depthWrite: false })
    this.gloss = kit.gloss.clone()
    const gloss = this.track(new MeshBasicMaterial({ map: this.gloss, transparent: true, opacity: 0.16, blending: AdditiveBlending, depthWrite: false }))
    const disc = std({ map: kit.disc, roughness: 0.5 })
    this.paper = std({ color: cssColor(color.bg), roughness: 0.92 })
    const face = () => std({ roughness: 0.9 })

    const add = (m: Mesh, x: number, y: number, z: number, parent: Group = this.body) => {
      m.position.set(x, y, z)
      parent.add(m)
      return m
    }
    const trayD = D - LID - 0.9
    add(new Mesh(g.tray, tray), 0, H / 2, -ZF + 0.6 + trayD / 2)
    add(new Mesh(g.back, [edge, edge, edge, edge, tray, tray]), 0, H / 2, -ZF + 0.3)
    const discZ = -ZF + 0.6 + trayD + 0.04
    this.disc = add(new Mesh(g.jacket, disc), JX, H / 2, discZ)
    // ジャケット（前蓋の内側）
    this.jacket = new Swap(g.jacket, [std({ roughness: 0.55 }), std({ roughness: 0.55 })], ZF - LID - 0.08, art)
    this.jacket.a.position.set(JX, H / 2, this.jacket.a.position.z)
    this.jacket.b.position.set(JX, H / 2, this.jacket.b.position.z)
    this.body.add(this.jacket.a, this.jacket.b)
    // 前蓋: 側面は光を拾う縁、正面はほぼ透明＋映り込み
    add(new Mesh(g.lid, [edge, edge, edge, edge, clear, clear]), 0, H / 2, ZF - LID / 2)
    add(new Mesh(g.face, gloss), 0, H / 2, ZF + 0.02)
    add(new Mesh(g.fold, edge), -W / 2 + HINGE, H / 2, ZF - 0.1)
    for (const y of [8, H - 8]) add(new Mesh(g.knuckle, edge), -W / 2 + 1.8, y, -ZF + 2.6)
    for (const y of [H / 2 - 30, H / 2 + 30]) add(new Mesh(g.tab, edge), JX + J / 2 - 1.2, y, ZF - LID + 0.25)

    // 帯: 前面〜底〜背面に回り込む紙
    const oy = (OBI_H - PAPER_T) / 2
    add(new Mesh(g.obiFront, this.paper), 0, oy, ZF + PAPER_T / 2 + 0.06, this.obi)
    add(new Mesh(g.obiFront, this.paper), 0, oy, -ZF - PAPER_T / 2 - 0.06, this.obi)
    add(new Mesh(g.obiBottom, this.paper), 0, -PAPER_T / 2, 0, this.obi)
    this.obiFace = new Swap(g.obiFace, [face(), face()], ZF + PAPER_T + 0.08, obiTex)
    this.obiFace.a.position.y = this.obiFace.b.position.y = oy
    this.obi.add(this.obiFace.a, this.obiFace.b)
    this.obi.visible = !!meta
    this.body.add(this.obi)

    this.body.position.set(0, LIFT, -ZF)
    this.pivot.add(this.body)
    this.pivot.rotation.order = 'YXZ'
    for (const m of this.mats) m.userData = { color: m.color.clone(), opacity: m.opacity, transparent: m.transparent }
  }

  private track<M extends Mat>(m: M): M {
    this.mats.push(m)
    return m
  }

  setArt(tex: Texture | null, url: string | null, now: number, fade: boolean) {
    this.artUrl = url
    this.jacket.set(tex, now, fade)
  }

  setObi(meta: TrackMeta | null, sig: string, tex: Texture | null, color: ObiColor, now: number, fade: boolean) {
    this.meta = meta
    this.obiSig = sig
    this.obi.visible = !!meta
    this.obiFace.set(tex, now, fade && !!meta)
    const c = cssColor(color.bg)
    this.paper.userData.color = c
    this.paper.color.copy(c).multiplyScalar(this.shade)
  }

  get busy() {
    return this.jacket.busy || this.obiFace.busy
  }

  /** 姿勢と陰り・不透明度を反映 */
  pose(yaw: number, pitch: number, now: number) {
    this.jacket.update(now)
    this.obiFace.update(now)
    // ジャケットが入っている間はディスクを描かない（フェード中に透けて見えないように）
    this.disc.visible = !this.jacket.a.visible || this.jacket.busy
    this.pivot.position.set(0, 0, ZF + this.z)
    this.pivot.rotation.set(this.tip + pitch, yaw, 0)
    // 映り込みは傾きに合わせて滑る
    this.gloss.offset.set(-(yaw - YAW) * 2.4, (this.tip + pitch) * 0.5)
    for (const m of this.mats) {
      const u = m.userData as { color: Color; opacity: number; transparent: boolean }
      if (m === this.jacket.b.material || (m === this.jacket.a.material && this.jacket.busy)) continue
      if (m === this.obiFace.b.material || (m === this.obiFace.a.material && this.obiFace.busy)) continue
      m.color.copy(u.color).multiplyScalar(this.shade)
      const tr = u.transparent || this.opacity < 1
      if (m.transparent !== tr) {
        m.transparent = tr
        m.needsUpdate = true
      }
      m.opacity = u.opacity * this.opacity
    }
  }

  setOpacity(a: number) {
    this.opacity = a
  }

  dispose() {
    this.pivot.removeFromParent()
    this.jacket.dispose()
    this.obiFace.dispose()
    this.gloss.dispose()
    for (const m of this.mats) m.dispose()
  }
}

interface Dig {
  out: CaseInstance
  inc: CaseInstance
  t0: number
  reduced: boolean
}

const FLOOR_VERT = /* glsl */ `
varying vec3 vW;
void main() {
  vec4 w = modelMatrix * vec4(position, 1.0);
  vW = w.xyz;
  gl_Position = projectionMatrix * viewMatrix * w;
}`
// 床（ブースの天板）: 地色と同じ色で、ケース手前だけ鏡面反射（先に描いた反転像）を薄く透かす。
// 反射して見えている像の高さ h を相似三角形で求め、下端から上へ消えていく。
const FLOOR_FRAG = /* glsl */ `
uniform vec3 uColor;
uniform float uCamY;
uniform float uCamZ;
uniform float uZ0;
uniform float uFade;
uniform float uStrength;
varying vec3 vW;
void main() {
  float d = vW.z - uZ0;
  float h = max(d, 0.0) * uCamY / max(uCamZ - vW.z, 1.0);
  float r = d > 0.0 ? uStrength * (1.0 - smoothstep(0.0, uFade, h)) : 0.0;
  gl_FragColor = vec4(uColor, 1.0 - r);
  #include <colorspace_fragment>
}`

export class CaseScene {
  private readonly renderer: WebGLRenderer
  private readonly scene = new Scene()
  private readonly world = new Group()
  private readonly camera = new PerspectiveCamera(FOV, 1, 10, 5000)
  private readonly floor: Mesh<PlaneGeometry, ShaderMaterial>
  private readonly kit: Kit
  private readonly ground = new Color(0, 0, 0)
  private groundTo = new Color(0, 0, 0)
  private current: CaseInstance | null = null
  private dig: Dig | null = null
  private raf = 0
  private last = 0
  private token = 0
  private disposed = false
  private lost = false
  private reduced: boolean
  private readonly mq: MediaQueryList
  private readonly ro: ResizeObserver
  readonly canvas: HTMLCanvasElement

  constructor(
    private readonly host: HTMLElement,
    private readonly ev: SceneEvents,
  ) {
    this.canvas = document.createElement('canvas')
    this.canvas.className = 'case3d-canvas'
    // WebGL2 が無い・作れないときはここで throw → 呼び出し側が平面表示に戻す
    this.renderer = new WebGLRenderer({ canvas: this.canvas, antialias: true, alpha: false, powerPreference: 'low-power' })
    host.appendChild(this.canvas)
    // 長時間の連続表示で発熱しないよう 1.5 まで（帯の文字はこれで十分読める）
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 1.5))
    this.renderer.outputColorSpace = SRGBColorSpace
    this.renderer.toneMapping = NoToneMapping
    this.renderer.autoClear = false

    this.kit = new Kit(Math.min(4, this.renderer.capabilities.getMaxAnisotropy()))

    // 暗い部屋に柔らかいキーライトが左上から 1 灯。周辺はわずかに落ちる
    const key = new SpotLight(0xffffff, 2.9, 0, 21 * DEG, 1, 0)
    key.position.set(-300, 520, 620)
    key.target.position.set(-12, H * 0.62, 0)
    const fill = new HemisphereLight(0xffffff, 0x303030, 1.7)
    this.world.add(key, key.target, fill)
    this.scene.add(this.world)

    this.floor = new Mesh(
      new PlaneGeometry(6000, 6000),
      new ShaderMaterial({
        vertexShader: FLOOR_VERT,
        fragmentShader: FLOOR_FRAG,
        transparent: true,
        uniforms: {
          uColor: { value: this.ground },
          uCamY: { value: 1 },
          uCamZ: { value: 1 },
          uZ0: { value: ZF + 0.4 },
          uFade: { value: 40 },
          uStrength: { value: 0.13 },
        },
      }),
    )
    this.floor.rotation.x = -Math.PI / 2
    this.scene.add(this.floor)

    this.mq = matchMedia('(prefers-reduced-motion: reduce)')
    this.reduced = this.mq.matches
    this.mq.addEventListener('change', this.onMotion)
    this.canvas.addEventListener('webglcontextlost', this.onLost)
    this.canvas.addEventListener('webglcontextrestored', this.onRestored)
    document.addEventListener('visibilitychange', this.onVisibility)
    this.ro = new ResizeObserver(() => this.resize())
    this.ro.observe(host)
    this.resize()
  }

  // ---- 入力 ----

  async show(input: CaseInput) {
    const token = ++this.token
    const url = input.art?.url ?? null
    let tex: Texture | null = null
    if (url && url !== this.current?.artUrl) {
      try {
        tex = await this.artTexture(url)
      } catch {
        tex = null
      }
      if (token !== this.token || this.disposed) {
        if (tex) release(tex)
        return
      }
    }
    try {
      this.apply(input, url, tex)
    } catch {
      if (tex) release(tex)
      this.ev.onError()
    }
  }

  private async artTexture(url: string): Promise<Texture> {
    const img = await loadImage(url)
    const w = img.naturalWidth
    const h = img.naturalHeight
    const side = Math.min(w, h)
    const s = Math.min(1024, side)
    const c = document.createElement('canvas')
    c.width = c.height = s
    c.getContext('2d')!.drawImage(img, (w - side) / 2, (h - side) / 2, side, side, 0, 0, s, s)
    return this.kit.tex(c)
  }

  private obiTexture(meta: TrackMeta, color: ObiColor, qr: boolean) {
    const t = this.kit.tex(paintObi(meta, color, qr, OBI_W / (OBI_H + PAPER_T)))
    return t
  }

  private apply(input: CaseInput, url: string | null, tex: Texture | null) {
    const now = performance.now()
    const color = input.art?.color ?? PAPER
    const meta = input.meta
    const artUrl = tex ? url : null
    const sig = meta ? JSON.stringify([meta.title, meta.artist, color.bg, color.fg, input.qr]) : ''
    this.groundTo = cssColor(meta || input.art ? color.ground : PAPER.ground)
    const cur = this.current
    const same = cur && (cur.meta && meta ? sameTrack(cur.meta, meta) : !cur.meta && !meta)

    if (cur && same) {
      // 同じ曲: アートと帯の差し替えだけ（クロスフェード）。入れ替わりの最中なら起き上がる途中のケースに差し替える
      if (url !== cur.artUrl) cur.setArt(tex, artUrl, now, true)
      else if (tex) release(tex)
      if (sig !== cur.obiSig) cur.setObi(meta, sig, meta ? this.obiTexture(meta, color, input.qr) : null, color, now, true)
      else cur.meta = meta
      this.kick()
      return
    }

    const next = new CaseInstance(this.kit, meta, artUrl, tex, sig, meta ? this.obiTexture(meta, color, input.qr) : null, color)
    this.world.add(next.pivot)
    if (!cur) {
      this.current = next
      this.ground.copy(this.groundTo)
    } else {
      this.finishDig()
      const out = this.current!
      this.current = next
      this.dig = { out, inc: next, t0: now, reduced: this.reduced }
      if (!this.reduced) {
        next.z = -(D + 7)
        next.tip = -9 * DEG
        next.shade = 0.45
      } else next.setOpacity(0)
    }
    this.kick()
  }

  private finishDig() {
    const d = this.dig
    if (!d) return
    this.dig = null
    d.out.dispose()
    d.inc.z = 0
    d.inc.tip = 0
    d.inc.shade = 1
    d.inc.setOpacity(1)
  }

  // ---- アニメーション ----

  private stepDig(now: number) {
    const d = this.dig
    if (!d) return
    const k = now - d.t0
    if (d.reduced) {
      // 動きを減らす: 短いクロスフェードだけ
      d.out.setOpacity(1 - clamp01(k / 180))
      d.inc.setOpacity(clamp01((k - 180) / 220))
      if (k >= 400) this.finishDig()
      return
    }
    // 手前のケース: 指で弾かれて前へ倒れる（はじめに初速、あとは重力で加速）
    const u = clamp01(k / 600)
    d.out.tip = 92 * DEG * (0.22 * u + 0.78 * u * u * u)
    // 倒れるほど面が下を向いて光から外れ、寝そべる手前で消える
    d.out.shade = 1 - 0.55 * u * u
    d.out.setOpacity(1 - smooth(0.8, 1, u))
    // 次のケース: 奥で後ろにもたれていたのが起き上がり、前へ出て少しだけ行き過ぎて止まる
    const v = clamp01((k - 120) / (DIG_MS - 120))
    const e = easeOutCubic(v)
    d.inc.z = -(D + 7) * (1 - e)
    d.inc.tip = -9 * DEG * (1 - easeOutBack(v))
    d.inc.shade = 0.45 + 0.55 * e
    if (k >= DIG_MS) this.finishDig()
  }

  private get animating() {
    return !!this.dig || !!this.current?.busy || !this.ground.equals(this.groundTo)
  }

  private frame = () => {
    // 遷移の開始時刻(performance.now)と同じ時計で進める（rAF の時刻は環境により基準がずれることがある）
    const now = performance.now()
    this.raf = 0
    if (this.disposed || this.lost || document.hidden) return
    const animating = this.animating
    const breathing = !this.reduced
    // 動きを減らす設定で静止中はループを止め、変化があったときだけ描く
    if (animating || breathing) this.raf = requestAnimationFrame(this.frame)
    // 静止中の呼吸は 30fps で十分（電池と発熱を抑える）
    if (!animating && breathing && now - this.last < 1000 / 30 - 2) return
    this.last = now
    this.draw(now)
  }

  /** 描画ループを（止まっていれば）再開する */
  private kick() {
    if (!this.raf && !this.disposed && !this.lost && !document.hidden) this.raf = requestAnimationFrame(this.frame)
  }

  private draw(now: number) {
    this.stepDig(now)
    // 地色は帯色に合わせてゆっくり移る
    const gc = this.ground
    const gt = this.groundTo
    gc.lerp(gt, 0.08)
    if (Math.abs(gc.r - gt.r) + Math.abs(gc.g - gt.g) + Math.abs(gc.b - gt.b) < 0.0015) gc.copy(gt)

    const t = now / 1000
    const yaw = YAW + (this.reduced ? 0 : 2.2 * DEG * Math.sin((t * Math.PI * 2) / 10.5))
    const pitch = this.reduced ? 0 : 0.9 * DEG * Math.sin((t * Math.PI * 2) / 13.7 + 1)
    this.current?.pose(yaw, pitch, now)
    this.dig?.out.pose(yaw, pitch, now)

    const r = this.renderer
    r.setClearColor(gc, 1)
    r.clear()
    // 1) 床に映る反転像 2) 床（反転像を地色で覆い、手前だけ透かす） 3) 実物
    this.world.scale.y = -1
    this.floor.visible = false
    r.render(this.scene, this.camera)
    r.clearDepth()
    this.world.scale.y = 1
    this.floor.visible = true
    r.render(this.scene, this.camera)
  }

  private resize() {
    const w = this.host.clientWidth
    const h = this.host.clientHeight
    if (!w || !h) return
    this.renderer.setSize(w, h, false)
    const aspect = w / h
    const tan = Math.tan((FOV / 2) * DEG)
    // 横画面: 高さの 80% をケースに（少し上に寄せて足元の映り込みを見せる）。縦画面: 幅の 88%
    let visH: number
    let lift: number
    if (aspect >= 1) {
      visH = Math.max(H / 0.8, W / 0.9 / aspect)
      lift = visH * 0.055
    } else {
      visH = W / 0.88 / aspect
      lift = visH * 0.1
    }
    const dist = visH / 2 / tan
    const ty = LIFT + H / 2 - lift
    this.camera.aspect = aspect
    this.camera.position.set(0, ty + dist * Math.sin(ELEV), dist * Math.cos(ELEV))
    this.camera.lookAt(0, ty, 0)
    this.camera.updateProjectionMatrix()
    const u = this.floor.material.uniforms
    u.uCamY.value = this.camera.position.y
    u.uCamZ.value = this.camera.position.z
    this.last = 0
    if (this.raf) cancelAnimationFrame(this.raf)
    this.raf = 0
    this.kick()
  }

  // ---- イベント ----

  private onVisibility = () => {
    if (!document.hidden) {
      this.last = 0
      this.kick()
    }
  }
  private onMotion = () => {
    this.reduced = this.mq.matches
    this.kick()
  }
  private onLost = (e: Event) => {
    e.preventDefault()
    this.lost = true
    if (this.raf) cancelAnimationFrame(this.raf)
    this.raf = 0
    this.ev.onLost()
  }
  private onRestored = () => {
    this.ev.onRestored()
  }

  dispose() {
    if (this.disposed) return
    this.disposed = true
    if (this.raf) cancelAnimationFrame(this.raf)
    this.ro.disconnect()
    this.mq.removeEventListener('change', this.onMotion)
    document.removeEventListener('visibilitychange', this.onVisibility)
    this.canvas.removeEventListener('webglcontextlost', this.onLost)
    this.canvas.removeEventListener('webglcontextrestored', this.onRestored)
    this.dig?.out.dispose()
    this.dig = null
    this.current?.dispose()
    this.current = null
    this.kit.dispose()
    this.floor.geometry.dispose()
    this.floor.material.dispose()
    // GPU コンテキストを即座に返す（作り直しが続いてもコンテキスト数の上限に当たらないように）
    if (!this.lost) this.renderer.forceContextLoss()
    this.renderer.dispose()
    this.canvas.remove()
  }
}
