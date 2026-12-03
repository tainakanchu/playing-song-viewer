import { useEffect } from 'react'

/** Wake Lock を保持し、初回タップで全画面化 */
export function useScreen() {
  useEffect(() => {
    let lock: WakeLockSentinel | null = null
    const acquire = async () => {
      try {
        if (document.visibilityState !== 'visible' || (lock && !lock.released)) return
        lock = (await navigator.wakeLock?.request('screen')) ?? null
      } catch {
        /* 未対応・拒否 */
      }
    }
    const onVis = () => void acquire()
    const onTap = () => {
      void acquire()
      if (!document.fullscreenElement) document.documentElement.requestFullscreen?.().catch(() => {})
    }
    void acquire()
    document.addEventListener('visibilitychange', onVis)
    document.addEventListener('click', onTap)
    return () => {
      document.removeEventListener('visibilitychange', onVis)
      document.removeEventListener('click', onTap)
      void lock?.release()
    }
  }, [])
}
