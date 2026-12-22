import { isAxiosError } from 'axios'
import { shallowReadonly, shallowRef } from 'vue'
import type { SearchQuery, SearchResponse } from '@/models/search'

type SearchState =
  | { kind: 'idle' | 'loading' | 'unready' | 'error' }
  | { kind: 'success' | 'empty'; result: SearchResponse }

type SearchFetcher = (query: SearchQuery, signal: AbortSignal) => Promise<SearchResponse>

export function useSiteSearch(fetchSearch: SearchFetcher) {
  const state = shallowRef<SearchState>({ kind: 'idle' })
  let pending: AbortController | undefined

  const cancel = (): void => {
    pending?.abort()
    pending = undefined
  }

  const load = async (query: SearchQuery): Promise<void> => {
    cancel()
    if (!query.q) {
      state.value = { kind: 'idle' }
      return
    }

    const request = new AbortController()
    pending = request
    state.value = { kind: 'loading' }
    try {
      const result = await fetchSearch(query, request.signal)
      if (pending === request) {
        state.value = { kind: result.items.length ? 'success' : 'empty', result }
      }
    } catch (error) {
      if (pending === request) {
        state.value = { kind: isAxiosError(error) && error.response?.status === 503 ? 'unready' : 'error' }
      }
    } finally {
      if (pending === request) {
        pending = undefined
      }
    }
  }

  return { state: shallowReadonly(state), load, cancel }
}
