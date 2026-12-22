import { defineConfig } from 'vitest/config'
import { template } from './testkit/setup.ts'

export default defineConfig({
  test: {
    maxWorkers: 5,
    projects: [
      { test: { name: 'unit', include: ['test/unit/**/*.test.ts'] } },
      {
        resolve: { alias: [{ find: /^.*\/shared\/plan\.json$/, replacement: `${template}/plan.json` }] },
        test: {
          name: 'device',
          include: ['test/device/**/*.test.ts'],
          globalSetup: ['testkit/setup.ts'],
          testTimeout: 600000,
          hookTimeout: 60000,
        },
      },
    ],
  },
})
