export interface Config {
  qr: boolean
  mode: 'ble' | 'http' | null
  any: boolean
}

interface Store {
  getItem(k: string): string | null
  setItem(k: string, v: string): void
  removeItem(k: string): void
}

const KEY = 'psv-config'
const KEYS = ['qr', 'mode', 'any'] as const

/** クエリパラメータを localStorage に永続化（インストール済み PWA は start_url にクエリが付かないため）。?reset=1 で消去 */
export function resolveConfig(search: string, store: Store | null): Config {
  const params = new URLSearchParams(search)
  let saved: Record<string, string> = {}
  try {
    if (params.get('reset') === '1') store?.removeItem(KEY)
    else saved = JSON.parse(store?.getItem(KEY) ?? '{}') ?? {}
  } catch {
    saved = {}
  }
  let changed = false
  for (const k of KEYS) {
    const v = params.get(k)
    if (v !== null) {
      saved[k] = v
      changed = true
    }
  }
  if (changed) {
    try {
      store?.setItem(KEY, JSON.stringify(saved))
    } catch {
      /* ignore */
    }
  }
  const m = saved.mode
  return { qr: saved.qr !== '0', mode: m === 'ble' || m === 'http' ? m : null, any: saved.any === '1' }
}

export function loadConfig(): Config {
  let store: Store | null = null
  try {
    store = localStorage
  } catch {
    /* ignore */
  }
  return resolveConfig(location.search, store)
}
