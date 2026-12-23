import { defineConfig } from '@playwright/test'

const port = Number(process.env.OPENDOT_TEST_PORT ?? 4173)
const origin = `http://127.0.0.1:${port}`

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
    baseURL: origin,
    headless: true,
    permissions: ['clipboard-read', 'clipboard-write'],
    viewport: { width: 1100, height: 900 },
  },
  webServer: {
    command: 'node e2e/serve.mjs',
    port,
    reuseExistingServer: false,
    timeout: 30000,
  },
})
