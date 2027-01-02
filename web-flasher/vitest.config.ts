import { defineConfig } from 'vitest/config'
import { template } from './testkit/setup.ts'

export default defineConfig({
  test: {
    maxWorkers: 5,
    projects: [
      {
        define: { __TARGET__: JSON.stringify('hosted'), __TEST_RELEASE__: 'null' },
        test: { name: 'unit', include: ['test/unit/**/*.test.ts'], testTimeout: 60000 },
      },
      {
        define: { __TARGET__: JSON.stringify('hosted'), __TEST_RELEASE__: 'null' },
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
