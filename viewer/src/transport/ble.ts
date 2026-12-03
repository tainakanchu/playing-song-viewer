import type { ConnStatus, Transport, TransportHandlers } from '../types'
import { normalizeMeta } from '../types'
import { FRAME_ART, FRAME_META, FrameReassembler, detectImageMime } from './frames'

export const SERVICE_UUID = '7a1f0001-5c8e-4b4e-9a6b-3d2f1e0c0b01'
export const STREAM_UUID = '7a1f0002-5c8e-4b4e-9a6b-3d2f1e0c0b01'
export const CONTROL_UUID = '7a1f0003-5c8e-4b4e-9a6b-3d2f1e0c0b01'

const SETUP_TIMEOUT_MS = 15000
const AUTO_MAX_FAILS = 3

export class BleTransport implements Transport {
  kind = 'ble' as const
  needsGesture = true
  private device: BluetoothDevice | null = null
  private stream: BluetoothRemoteGATTCharacteristic | null = null
  private control: BluetoothRemoteGATTCharacteristic | null = null
  private re = new FrameReassembler()
  private stopped = false
  private loop = false
  private auto = false
  private candidates: BluetoothDevice[] = []
  private wake: (() => void) | null = null
  private decoder = new TextDecoder()

  constructor(
    private h: TransportHandlers,
    private acceptAll = false,
  ) {}

  private set(s: ConnStatus) {
    this.h.onStatus(s)
  }

  private sleep(ms: number) {
    return new Promise<void>((r) => {
      const t = setTimeout(r, ms)
      this.wake = () => {
        clearTimeout(t)
        r()
      }
    })
  }

  /** 以前許可済みのデバイスがあればチューザなしで再接続を試みる（各デバイス数回まで） */
  async start() {
    const bt = navigator.bluetooth as Bluetooth & { getDevices?: () => Promise<BluetoothDevice[]> }
    if (!bt?.getDevices) return
    try {
      const devs = await bt.getDevices()
      if (!devs.length || this.device || this.stopped) return
      this.auto = true
      this.candidates = devs.slice(1)
      this.attach(devs[0])
      this.set('connecting')
      void this.reconnectLoop()
    } catch {
      /* ignore */
    }
  }

  /** ユーザー操作内で呼ぶ */
  async connect() {
    if (!this.device?.gatt?.connected) this.set('connecting')
    try {
      const dev = await navigator.bluetooth.requestDevice(
        this.acceptAll
          ? { acceptAllDevices: true, optionalServices: [SERVICE_UUID] }
          : { filters: [{ services: [SERVICE_UUID] }], optionalServices: [SERVICE_UUID] },
      )
      this.auto = false
      this.candidates = []
      this.attach(dev)
      void this.reconnectLoop()
    } catch (e) {
      this.set(this.device?.gatt?.connected ? 'connected' : this.device ? 'reconnecting' : 'idle')
      if ((e as Error)?.name !== 'NotFoundError') console.warn(e)
    }
  }

  private attach(dev: BluetoothDevice) {
    const old = this.device
    if (old && old !== dev) {
      old.removeEventListener('gattserverdisconnected', this.onDisc)
      try {
        old.gatt?.disconnect() // 保留中の connect() を reject させる
      } catch {
        /* ignore */
      }
    }
    this.device = dev
    dev.removeEventListener('gattserverdisconnected', this.onDisc)
    dev.addEventListener('gattserverdisconnected', this.onDisc)
    this.wake?.() // バックオフ待ちを即中断してリターゲット
  }

  private detach() {
    this.device?.removeEventListener('gattserverdisconnected', this.onDisc)
    this.device = null
  }

  private onDisc = () => {
    if (this.stopped) return
    this.set('reconnecting')
    void this.reconnectLoop()
  }

  private async reconnectLoop() {
    if (this.loop) return
    this.loop = true
    let delay = 500
    let fails = 0
    try {
      while (!this.stopped && this.device) {
        const dev = this.device
        try {
          await this.connectGatt(dev)
          if (this.device !== dev) continue // 途中で別デバイスに切替
          if (!dev.gatt?.connected) throw new Error('disconnected during setup')
          this.set('connected')
          return
        } catch (e) {
          if (this.device !== dev) {
            delay = 500
            fails = 0
            continue
          }
          console.warn('BLE connect failed', e)
          fails++
          if (this.auto && fails >= AUTO_MAX_FAILS) {
            const next = this.candidates.shift()
            if (next) {
              this.attach(next)
              fails = 0
              continue
            }
            this.detach()
            this.auto = false
            this.set('idle')
            return
          }
          this.set('reconnecting')
          await this.sleep(delay)
          delay = Math.min(delay * 2, 5000)
        }
      }
    } finally {
      this.loop = false
    }
  }

  private async connectGatt(dev: BluetoothDevice) {
    let timer: ReturnType<typeof setTimeout> | undefined
    const timeout = new Promise<never>((_, rej) => {
      timer = setTimeout(() => {
        try {
          dev.gatt?.disconnect()
        } catch {
          /* ignore */
        }
        rej(new Error('connect timeout'))
      }, SETUP_TIMEOUT_MS)
    })
    try {
      await Promise.race([this.setup(dev), timeout])
    } finally {
      clearTimeout(timer)
    }
  }

  private async setup(dev: BluetoothDevice) {
    const server = dev.gatt!.connected ? dev.gatt! : await dev.gatt!.connect()
    const service = await server.getPrimaryService(SERVICE_UUID)
    const stream = await service.getCharacteristic(STREAM_UUID)
    const control = await service.getCharacteristic(CONTROL_UUID)
    if (this.stream) this.stream.removeEventListener('characteristicvaluechanged', this.onValue)
    this.stream = stream
    this.control = control
    this.re.reset()
    stream.addEventListener('characteristicvaluechanged', this.onValue)
    await stream.startNotifications()
    await this.writeControl()
  }

  private async writeControl() {
    const c = this.control
    if (!c) return
    const req = new Uint8Array([0x01])
    if (c.properties.write) await c.writeValueWithResponse(req)
    else await c.writeValueWithoutResponse(req)
  }

  async resend() {
    try {
      await this.writeControl()
    } catch (e) {
      console.warn('resend failed', e)
    }
  }

  private onValue = (ev: Event) => {
    const dv = (ev.target as BluetoothRemoteGATTCharacteristic).value
    if (!dv) return
    const out = this.re.push(new Uint8Array(dv.buffer, dv.byteOffset, dv.byteLength))
    if (!out) return
    if (out.type === FRAME_META) {
      try {
        const meta = normalizeMeta(JSON.parse(this.decoder.decode(out.data)))
        meta.seq = out.seq // ヘッダの seq を正とする
        this.h.onMeta(meta)
      } catch (e) {
        console.warn('bad meta', e)
      }
    } else if (out.type === FRAME_ART) {
      this.h.onArt(out.seq, out.data ? new Blob([out.data as BlobPart], { type: detectImageMime(out.data) }) : null)
    }
  }

  stop() {
    this.stopped = true
    this.wake?.()
    this.stream?.removeEventListener('characteristicvaluechanged', this.onValue)
    this.device?.removeEventListener('gattserverdisconnected', this.onDisc)
    if (this.device?.gatt?.connected) this.device.gatt.disconnect()
  }
}
