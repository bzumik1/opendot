import { defineConfig } from '@playwright/test'

const origin = `http://127.0.0.1:${process.env.OPENDOT_TEST_PORT ?? 4173}`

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
    url: `${origin}/index.html`,
    reuseExistingServer: false,
    timeout: 30000,
  },
})
