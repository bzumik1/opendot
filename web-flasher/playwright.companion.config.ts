import { defineConfig } from '@playwright/test'
import parts from './companion-parts.json' with { type: 'json' }

export default defineConfig({
  testDir: 'e2e',
  testMatch: [...parts.browser.flatMap((part) => part.tests), ...parts.by_hand.map((entry) => entry.file)],
  timeout: 420000,
  expect: { timeout: 30000 },
  workers: 1,
  fullyParallel: false,
  reporter: [['list']],
  globalSetup: './e2e/setup.ts',
  use: { headless: true, viewport: { width: 1100, height: 900 } },
  projects: [
    { name: 'chromium', use: { browserName: 'chromium' } },
    { name: 'firefox', use: { browserName: 'firefox' } },
    { name: 'webkit', use: { browserName: 'webkit' } },
  ],
})
