import { expect, test } from 'bun:test'
import { AxiosError, AxiosHeaders } from 'axios'
import type { SearchResponse } from '@/models/search'
import { useSiteSearch } from './useSiteSearch'

const request = { q: 'тест', start: 1 }
const empty: SearchResponse = { total: 0, page: 1, pages: 0, elapsed_ms: 0, items: [] }
const found: SearchResponse = {
  ...empty,
  total: 1,
  pages: 1,
  items: [{ kind: 'page', url: '/', title: 'Главная', snippet: [] }],
}

test('goes from idle through loading to empty', async () => {
  const search = useSiteSearch(async () => empty)

  expect(search.state.value).toEqual({ kind: 'idle' })
  const load = search.load(request)
  expect(search.state.value).toEqual({ kind: 'loading' })
  await load

  expect(search.state.value).toEqual({ kind: 'empty', result: empty })
})

test('cancels the old request and ignores its late results', async () => {
  const previous = Promise.withResolvers<SearchResponse>()
  const current = Promise.withResolvers<SearchResponse>()
  const signals: AbortSignal[] = []
  const search = useSiteSearch((query, signal) => {
    signals.push(signal)
    return query.start === 1 ? previous.promise : current.promise
  })

  const firstLoad = search.load(request)
  const secondLoad = search.load({ ...request, start: 11 })
  current.resolve(found)
  await secondLoad
  previous.resolve(empty)
  await firstLoad

  expect(signals.map(signal => signal.aborted)).toEqual([true, false])
  expect(search.state.value).toEqual({ kind: 'success', result: found })
})

test('clears results on an empty search and ignores a pending failure', async () => {
  const pending = Promise.withResolvers<SearchResponse>()
  const search = useSiteSearch(() => pending.promise)

  const load = search.load(request)
  await search.load({ ...request, q: '' })
  pending.reject(new Error('request failed'))
  await load

  expect(search.state.value).toEqual({ kind: 'idle' })
})

test.each([[400, 'invalid'], [503, 'unready'], [500, 'error']] as const)('reports HTTP %s as %s', async (status, kind) => {
  const config = { headers: new AxiosHeaders() }
  const error = new AxiosError(undefined, undefined, config, undefined, {
    config, status, statusText: '', data: '', headers: new AxiosHeaders(),
  })
  const search = useSiteSearch(async () => { throw error })

  await search.load(request)

  expect(search.state.value).toEqual({ kind })
})
