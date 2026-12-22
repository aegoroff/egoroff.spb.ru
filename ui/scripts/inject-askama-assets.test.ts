import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { compactTemplate, injectAssets } from './inject-askama-assets'

const template = readFileSync(new URL('../public/index.html', import.meta.url), 'utf8')
const entry = { file: 'js/main-123.js', isEntry: true }

describe('compactTemplate', () => {
  test('keeps inline separators, non-breaking spaces and adjacent elements', () => {
    const source = '<p>\r\n  <b>one</b>\n\n  <i>two</i><i>three</i>&nbsp;\u00a0\n</p>'

    expect(compactTemplate(source)).toBe('<p> <b>one</b> <i>two</i><i>three</i>&nbsp;\u00a0 </p>')
  })

  test('keeps comments, attribute values and Askama expressions verbatim', () => {
    const link = '<a title="a\n  b" href="{{ url }}">{{ " | " }}</a>'
    const source = `<!--noindex-->\n    ${link}\n<!--/noindex-->`

    expect(compactTemplate(source)).toBe(`<!--noindex--> ${link} <!--/noindex-->`)
  })

  test.each(['pre', 'code', 'textarea', 'script', 'style', 'title', 'noscript', 'svg', 'math'])(
    'preserves whitespace in <%s> and resumes after its closing tag',
    (tag) => {
      const block = `<${tag}>\n    <code>\n  a\n\n  b\n</code>\n  </${tag}>`

      expect(compactTemplate(`${block}\n    <p>next</p>`)).toBe(`${block} <p>next</p>`)
    },
  )
})

describe('injectAssets', () => {
  test('injects each stylesheet into the head and only the entry script into the body', () => {
    const manifest = {
      main: { ...entry, css: ['css/main.css'] },
      styles: { file: 'css/main.css' },
      lazy: { file: 'js/lazy.js', css: ['css/lazy.css'] },
    }

    const html = injectAssets(template, manifest)

    const [head, body] = html.split('</head>')
    expect(head.match(/href="\/css\/main.css"/g)).toHaveLength(1)
    expect(head).toContain('href="/css/lazy.css"')
    expect(body).toContain('<script type="module" src="/js/main-123.js"></script>')
    expect(html.match(/<script /g)).toHaveLength(1)
    expect(html).not.toContain('will be auto injected')
  })

  test('supports a build without CSS', () => {
    const html = injectAssets(template, { main: entry })

    expect(html).not.toContain('href="/css/')
    expect(html).not.toContain('will be auto injected')
  })

  test('loads styles and fonts without a third-party stylesheet or preconnect', () => {
    const manifest = { main: { ...entry, css: ['css/main.css'] } }

    const [head] = injectAssets(template, manifest).split('</head>')

    expect(head.match(/<link[^>]*rel="stylesheet"[^>]*>/g)).toEqual([
      '<link rel="stylesheet" href="/css/main.css">',
    ])
    expect(head).not.toContain('rel="preconnect"')
  })

  test('rejects a missing entry', () => {
    expect(() => injectAssets(template, {})).toThrow('entry chunk')
  })

  test('rejects missing or duplicate markers', () => {
    const manifest = { main: entry }

    expect(() => injectAssets('<html></html>', manifest)).toThrow('exactly one')
    expect(() => injectAssets(template + template, manifest)).toThrow('exactly one')
  })
})
