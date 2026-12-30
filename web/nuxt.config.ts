import tailwindcss from '@tailwindcss/vite'
import { BUNDLED_ICONS } from './app/constants/icons'

// Development proxy target only. Production is served same-origin by the Rust backend.
const devBackend = process.env.PRH_DEV_BACKEND ?? 'http://127.0.0.1:8787'

export default defineNuxtConfig({
  compatibilityDate: '2026-12-01',
  future: { compatibilityVersion: 4 },
  ssr: false,
  spaLoadingTemplate: false,
  devtools: { enabled: false },

  modules: ['@nuxt/icon', '@vite-pwa/nuxt'],

  css: ['~/assets/css/main.css'],

  app: {
    head: {
      // Do not set data-wl-theme here: /theme-init.js owns that attribute.
      htmlAttrs: { lang: 'en' },
      title: 'Horizon',
      meta: [
        { charset: 'utf-8' },
        { name: 'viewport', content: 'width=device-width, initial-scale=1, viewport-fit=cover' },
        { name: 'description', content: 'Self-hosted pull request dashboard for maintainers and contributors.' },
        { name: 'color-scheme', content: 'light dark', tagPriority: 'critical' },
        { name: 'theme-color', content: '#0A171E', tagPriority: 'critical' },
        { name: 'referrer', content: 'no-referrer' },
      ],
      link: [
        { rel: 'icon', type: 'image/svg+xml', href: '/icons/icon.svg' },
        { rel: 'apple-touch-icon', sizes: '180x180', href: '/icons/apple-touch-icon.png' },
      ],
      script: [{ src: '/theme-init.js', tagPosition: 'head', tagPriority: 'high' }],
    },
  },

  experimental: {
    // The dashboard checks the build before restoring its queue.
    checkOutdatedBuildInterval: false,
    // Avoids the inline import map so a strict script-src policy stays possible.
    entryImportMap: false,
  },

  icon: {
    mode: 'svg',
    fallbackToApi: false,
    provider: 'none',
    clientBundle: {
      icons: [...BUNDLED_ICONS],
      scan: false,
    },
  },

  vite: {
    plugins: [tailwindcss()],
    server: {
      proxy: {
        '/api': { target: devBackend },
        '/auth': { target: devBackend },
        '/events': { target: devBackend },
      },
    },
  },

  pwa: {
    registerType: 'autoUpdate',
    injectRegister: false,
    manifest: {
      id: '/',
      name: 'Horizon',
      short_name: 'Horizon',
      description: 'Self-hosted pull request dashboard for maintainers and contributors.',
      lang: 'en',
      start_url: '/',
      scope: '/',
      display: 'standalone',
      background_color: '#0A171E',
      theme_color: '#0A171E',
      icons: [
        { src: '/icons/icon.svg', sizes: 'any', type: 'image/svg+xml', purpose: 'any' },
        { src: '/icons/icon-maskable.svg', sizes: 'any', type: 'image/svg+xml', purpose: 'maskable' },
        { src: '/icons/pwa-192x192.png', sizes: '192x192', type: 'image/png', purpose: 'any' },
        { src: '/icons/pwa-512x512.png', sizes: '512x512', type: 'image/png', purpose: 'any' },
        { src: '/icons/pwa-maskable-512x512.png', sizes: '512x512', type: 'image/png', purpose: 'maskable' },
      ],
      shortcuts: [
        { name: 'Inbox', url: '/?kind=inbox' },
        { name: 'Maintainer', url: '/?view=maintainer' },
        { name: 'My PRs', url: '/?view=mine' },
      ],
    },
    // Shell only. API and private data must never be cached.
    generateSW: {
      globPatterns: ['**/*.{js,css,html,svg,png,ttf}'],
      navigateFallback: '/',
      navigateFallbackDenylist: [
        /^\/api\//,
        /^\/auth\//,
        /^\/events/,
        /^\/metrics/,
        /^\/healthz/,
        /^\/readyz/,
      ],
      runtimeCaching: [],
      cleanupOutdatedCaches: true,
      skipWaiting: true,
      clientsClaim: true,
    },
    client: {
      registerPlugin: false,
      installPrompt: false,
    },
    devOptions: {
      enabled: false,
    },
  },

  typescript: {
    strict: true,
  },
})
