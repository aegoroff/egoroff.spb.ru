import { fileURLToPath } from 'node:url'
import { expect, test } from 'bun:test'
import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'
import { createSSRApp } from 'vue'
import { renderToString } from 'vue/server-renderer'
import type { SearchResult } from '@/models/search'

const source = fileURLToPath(new URL('../', import.meta.url))

test('escapes result text, rejects unsafe links and labels untitled results', async () => {
  const server = await createServer({
    root: source,
    configFile: false,
    plugins: [vue()],
    resolve: { alias: { '@': source } },
    server: { middlewareMode: true, watch: null, ws: false },
  })
  const items: SearchResult[] = [{
    kind: 'page',
    url: 'javascript:alert(1)',
    title: '<script>title</script>',
    snippet: [
      { text: 'Start <b>text</b> ', matched: false },
      { text: '<img src=x onerror=alert(1)>', matched: true },
      { text: ' End', matched: false },
    ],
  }, {
    kind: 'post',
    url: '/blog/untitled/',
    title: '  ',
    snippet: [],
  }]

  try {
    const { default: SearchResulter } = await server.ssrLoadModule('/components/SearchResulter.vue')
    const html = (await renderToString(createSSRApp(SearchResulter, { items }))).replaceAll(/<!--.*?-->/g, '')

    expect(html).toContain('&lt;script&gt;title&lt;/script&gt;')
    expect(html).toContain('Start &lt;b&gt;text&lt;/b&gt; <mark>&lt;img src=x onerror=alert(1)&gt;</mark> End')
    expect(html).not.toContain('href="javascript:')
    expect(html).toContain('<a href="/blog/untitled/">/blog/untitled/</a>')
  } finally {
    await server.close()
  }
})
