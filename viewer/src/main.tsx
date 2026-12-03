import { createRoot } from 'react-dom/client'
import { registerSW } from 'virtual:pwa-register'
import { App } from './App'
import './styles.css'

// registerType: 'prompt'。新バージョンは次回起動時に適用（演奏中に自動リロードしない）
registerSW({ immediate: true })
createRoot(document.getElementById('root')!).render(<App />)
