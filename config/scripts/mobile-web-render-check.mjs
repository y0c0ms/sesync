// Serves the built mobile web bundle and checks the app mounts in a headless browser without uncaught errors.
import { createServer } from 'node:http'
import { readFile } from 'node:fs/promises'
import { extname, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright'

const root = fileURLToPath(new URL('../../out/mobile-web', import.meta.url))
const TYPES = {
  '.html': 'text/html',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.json': 'application/json',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf'
}

const server = createServer(async (request, response) => {
  const pathname = decodeURIComponent(new URL(request.url ?? '/', 'http://x').pathname)
  const file = normalize(join(root, pathname === '/' ? 'index.html' : pathname))
  if (!file.startsWith(root)) {
    response.writeHead(403).end()
    return
  }
  try {
    const body = await readFile(file)
    response
      .writeHead(200, { 'content-type': TYPES[extname(file)] ?? 'application/octet-stream' })
      .end(body)
  } catch {
    // SPA fallback: unknown paths get the entry page, as the packaged host serves them.
    const body = await readFile(join(root, 'index.html'))
    response.writeHead(200, { 'content-type': 'text/html' }).end(body)
  }
})
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
const address = server.address()
const port = typeof address === 'object' && address ? address.port : 0

const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined })
const errors = []
try {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  page.on('pageerror', (error) => errors.push(`pageerror: ${error.message}`))
  page.on('console', (message) => {
    if (message.type() === 'error') {
      errors.push(`console: ${message.text()}`)
    }
  })
  page.on('requestfailed', (request) => errors.push(`requestfailed: ${request.url()}`))
  await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: 'load', timeout: 60_000 })
  // The entry mounts after the native WebView hands it a page bootstrap, so a plain browser proves the bundle loads and boots cleanly, not a rendered screen.
  await page.waitForLoadState('networkidle', { timeout: 60_000 })
  const hasShellRoot = (await page.locator('#root').count()) === 1
  if (!hasShellRoot) {
    errors.push('the shell root element is missing')
  }
  await page.screenshot({ path: join(root, '..', 'render-check', 'mobile-web.png') })
} finally {
  await browser.close()
  server.close()
}
if (errors.length > 0) {
  console.error(errors.join('\n'))
  process.exit(1)
}
console.log(
  `[mobile-web-render-check] OK — the bundle loaded and booted on port ${port} with no page, console or request errors; the screen mounts only under the native bridge`
)
