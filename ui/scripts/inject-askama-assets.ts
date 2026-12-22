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

if (import.meta.main) {
  const outDir = resolve(import.meta.dirname, '../../static/dist')
  const template = readFileSync(resolve(import.meta.dirname, '../public/index.html'), 'utf8')
  const manifest = JSON.parse(readFileSync(resolve(outDir, '.vite/manifest.json'), 'utf8'))
  const html = injectAssets(template, manifest)
  const cssDir = resolve(outDir, 'css')
  mkdirSync(cssDir, { recursive: true })
  for (const font of ['open-sans', 'noto-serif']) {
    const license = new URL(import.meta.resolve(`@fontsource-variable/${font}/LICENSE`))
    copyFileSync(license, resolve(cssDir, `${font}-OFL.txt`))
  }
  writeFileSync(resolve(outDir, 'index.html'), html)
  console.log(`Injected assets into ${outDir}/index.html`)
}
