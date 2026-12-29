/// <reference types="vitest/config" />
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

export default defineConfig({
  plugins: [react()],
  // Relative, so the console also works behind a proxy that serves it
  // under a path of its own, as PSF Guard's tunnel to a rig will.
  base: './',
  server: {
    proxy: {
      '/api': 'http://127.0.0.1:7340',
    },
  },
  test: {
    include: ['src/**/*.{test,spec}.{ts,tsx}'],
    environment: 'jsdom',
    setupFiles: ['./src/test/setup.ts'],
    globals: true,
    // jsdom tests can take seconds on a loaded CI runner.
    testTimeout: 20_000,
  },
})
