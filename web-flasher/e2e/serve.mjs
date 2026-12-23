import { createServer } from 'node:http'
import { readFile } from 'node:fs/promises'
import { extname, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../dist-test/', import.meta.url))
const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' }
const first = Number(process.env.OPENDOT_TEST_PORT ?? 4173)
const targets = { [first]: 'hosted', [first + 1]: 'companion' }

for (const [port, target] of Object.entries(targets)) {
  createServer(async (request, response) => {
    const url = new URL(request.url ?? '/', 'http://127.0.0.1')
    const path = normalize(url.pathname === '/' ? '/index.html' : url.pathname)
    if (path.includes('..')) {
      response.writeHead(400).end()
      return
    }
    try {
      const data = await readFile(join(root, target, path))
      response.writeHead(200, { 'content-type': types[extname(path)] ?? 'application/octet-stream' }).end(data)
    } catch {
      response.writeHead(404).end('not found')
    }
  }).listen(Number(port), '127.0.0.1')
}
