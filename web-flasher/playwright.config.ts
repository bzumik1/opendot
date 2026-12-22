import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: 'e2e',
  testMatch: '*.spec.ts',
  timeout: 240000,
  expect: { timeout: 30000 },
  workers: 1,
  fullyParallel: false,
  reporter: [['list']],
  globalSetup: './e2e/setup.ts',
  use: {
    baseURL: 'http://127.0.0.1:4173',
    headless: true,
    permissions: ['clipboard-read', 'clipboard-write'],
    viewport: { width: 1100, height: 900 },
  },
  webServer: {
    command: 'node e2e/serve.mjs',
    url: 'http://127.0.0.1:4173/index.html',
    reuseExistingServer: false,
    timeout: 30000,
  },
})
