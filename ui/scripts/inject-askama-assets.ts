import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import type { Manifest } from 'vite'

const stylesMarker = '<!-- built styles will be auto injected -->'
const scriptsMarker = '<!-- built scripts will be auto injected -->'

export function injectAssets(html: string, manifest: Manifest): string {
  const chunks = Object.values(manifest)
  const entry = chunks.find((chunk) => chunk.isEntry)
  if (!entry?.file) {
    throw new Error('Vite manifest does not contain an entry chunk')
  }

  for (const marker of [stylesMarker, scriptsMarker]) {
    if (!html.includes(marker) || html.indexOf(marker) !== html.lastIndexOf(marker)) {
      throw new Error(`Expected exactly one ${marker} in public/index.html`)
    }
  }

  const styles = new Set<string>()
  for (const chunk of chunks) {
    for (const file of chunk.css ?? []) styles.add(file)
    if (chunk.file.endsWith('.css')) styles.add(chunk.file)
  }

  const links = [...styles].map((file) => `<link rel="stylesheet" href="/${file}">`)
  return html
    .replace(stylesMarker, links.join('\n    '))
    .replace(scriptsMarker, `<script type="module" src="/${entry.file}"></script>`)
}

export function compactTemplate(html: string): string {
  let preserveDepth = 0
  return new HTMLRewriter()
    .on('pre, code, textarea, script, style, title, noscript, svg, math', {
      element(element) {
        preserveDepth++
        element.onEndTag(() => { preserveDepth-- })
      },
    })
    .onDocument({
      text(chunk) {
        if (preserveDepth || !chunk.text.includes('\n')) return

        // Keep a separator for inline elements. Leave attributes, entities and
        // the contents of Askama expressions intact.
        const compact = chunk.text.replace(/^[ \t\r\n]+|[ \t\r\n]+$/g, ' ')
        chunk.replace(compact, { html: true })
      },
    })
    .transform(html)
}

if (import.meta.main) {
  const outDir = resolve(import.meta.dirname, '../../static/dist')
  const publicDir = resolve(import.meta.dirname, '../public')
  const manifest = JSON.parse(readFileSync(resolve(outDir, '.vite/manifest.json'), 'utf8'))
  for (const path of new Bun.Glob('**/*.html').scanSync(publicDir)) {
    const source = readFileSync(resolve(publicDir, path), 'utf8')
    const html = path === 'index.html' ? injectAssets(source, manifest) : source
    writeFileSync(resolve(outDir, path), compactTemplate(html))
  }
  const cssDir = resolve(outDir, 'css')
  mkdirSync(cssDir, { recursive: true })
  for (const font of ['open-sans', 'noto-serif']) {
    const license = new URL(import.meta.resolve(`@fontsource-variable/${font}/LICENSE`))
    copyFileSync(license, resolve(cssDir, `${font}-OFL.txt`))
  }
  console.log(`Injected assets and compacted Askama templates in ${outDir}`)
}
