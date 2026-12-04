import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import { VitePWA } from 'vite-plugin-pwa'

// base './' : GitHub Pages (/playing-song-viewer/) とエージェント配信 (/) の両方で同一ビルドが動く。
export default defineConfig({
  base: './',
  // three.js（3D 表示）を本体に静的に含める（Bluefy は SW が無いため、初回ロードで全コードを読み込んでおく）。PWA の precache 上限 2MiB には収まる
  build: { chunkSizeWarningLimit: 1000 },
  plugins: [
    react(),
    VitePWA({
      registerType: 'prompt',
      injectRegister: 'auto',
      workbox: {
        globPatterns: ['**/*.{js,css,html,svg,png,ico,webmanifest}'],
        navigateFallback: 'index.html',
        // /api/* はキャッシュ・フォールバック対象外
        navigateFallbackDenylist: [/^\/api\//],
        cleanupOutdatedCaches: true,
        skipWaiting: false,
        clientsClaim: false,
      },
      manifest: {
        name: 'Now Playing',
        short_name: 'Now Playing',
        description: 'DJ now-playing display',
        display: 'fullscreen',
        orientation: 'any',
        background_color: '#000000',
        theme_color: '#000000',
        start_url: './',
        scope: './',
        icons: [
          { src: 'icon-192.png', sizes: '192x192', type: 'image/png' },
          { src: 'icon-512.png', sizes: '512x512', type: 'image/png' },
          { src: 'icon.svg', sizes: 'any', type: 'image/svg+xml', purpose: 'any maskable' },
        ],
      },
    }),
  ],
  test: { environment: 'node' },
})
