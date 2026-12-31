import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import type { InlineConfig, Plugin } from 'vite'

export type Target = 'hosted' | 'companion'

export const here = resolve(fileURLToPath(new URL('..', import.meta.url)))

export const HOSTED_CSP = [
  "default-src 'none'",
  "script-src 'self'",
  "style-src 'self'",
  "img-src 'self'",
  "connect-src 'self'",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
  "require-trusted-types-for 'script'",
].join('; ')

const policy = (): Plugin => ({
  name: 'opendot-csp',
  apply: 'build',
  transformIndexHtml: {
    order: 'post',
    handler: (html, context) => {
      const tag = `<meta http-equiv="Content-Security-Policy" content="${HOSTED_CSP}">`
      if (context.server) return html
      return html.replace(/<head([^>]*)>/, `<head$1>\n    ${tag}`)
    },
  },
})

export interface Options {
  target: Target
  root?: string
  outDir?: string
  plan?: string | null
  release?: object | null
}

export const makeConfig = (options: Options): InlineConfig => {
  const root = options.root ?? here
  const alias = options.plan ? [{ find: /^.*\/shared\/plan\.json$/, replacement: options.plan }] : []
  return {
    root,
    configFile: false,
    base: './',
    logLevel: 'warn',
    define: { __TARGET__: JSON.stringify(options.target), __TEST_RELEASE__: JSON.stringify(options.release ?? null) },
    resolve: { alias },
    plugins: options.target === 'hosted' ? [policy()] : [],
    build: {
      outDir: options.outDir ?? resolve(here, 'dist', options.target),
      emptyOutDir: true,
      sourcemap: false,
      assetsInlineLimit: 0,
      cssCodeSplit: false,
      modulePreload: { polyfill: false },
      reportCompressedSize: false,
      copyPublicDir: true,
      license: { fileName: 'licenses.md' },
      rollupOptions: { output: { entryFileNames: 'assets/[name]-[hash].js', chunkFileNames: 'assets/[name]-[hash].js', assetFileNames: 'assets/[name]-[hash][extname]' } },
    },
  }
}
