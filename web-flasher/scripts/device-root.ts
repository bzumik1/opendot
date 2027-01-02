import type { Plugin } from 'vite'

export const deviceRoot = (root: string): Plugin => ({
  name: 'opendot-device-root',
  enforce: 'pre',
  transform(code, id) {
    if (!id.endsWith('/src/core/od1.ts')) return null
    if (!code.includes("root: ''")) throw new Error('od1.ts has no device root to move')
    return code.replace("root: ''", `root: ${JSON.stringify(root)}`)
  },
})
