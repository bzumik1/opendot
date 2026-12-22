import { defineConfig } from 'vite'
import { makeConfig } from './scripts/config.ts'

const { root, resolve, define, plugins } = makeConfig({ target: 'companion' })

export default defineConfig({ root, resolve, define, plugins, server: { host: '127.0.0.1' } })
