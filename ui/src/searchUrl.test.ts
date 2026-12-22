import { expect, test } from 'bun:test'
import { localResultUrl, readSearchUrl, searchUrl, startOfPage } from './searchUrl'

const origin = 'https://egoroff.spb.ru'

test('serializes a shareable search URL with the one-based offset', () => {
  const query = { q: 'C++ & поиск', start: startOfPage(3) }
  const url = new URL(searchUrl(query), origin)

  expect(url.pathname).toBe('/search/')
  expect(url.searchParams.get('start')).toBe('21')
  expect(readSearchUrl(url)).toEqual(query)
})

test.each([
  ['?q=test#3', 21],
  ['?q=test&start=11#3', 11],
  ['?q=test#3abc', 1],
  ['?q=test&start=-1', 1],
  ['?q=test&start=10001', 10_001],
  ['?q=test&start=10002', 1],
  ['?q=test&start=9007199254740992', 1],
])('reads %s with start %s', (suffix, start) => {
  const url = new URL(`/search/${suffix}`, origin)

  expect(readSearchUrl(url)).toEqual({ q: 'test', start })
})

test.each([
  'javascript:alert(1)',
  '//example.com/',
  '/\\example.com/',
  '/\t/example.com/',
])('rejects unsafe result URL %s', (url) => {
  expect(localResultUrl(url)).toBeUndefined()
})

test('accepts percent-encoded paths on the site', () => {
  expect(localResultUrl('/storage/files/C%2B%2B.zip')).toBe('/storage/files/C%2B%2B.zip')
})
