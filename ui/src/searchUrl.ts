import type { SearchQuery } from '@/models/search'
import { toQuery } from '@/util'

const ITEMS_PER_PAGE = 10
export const MAX_SEARCH_PAGE = 1_001

export function startOfPage(page: number): number {
  return (page - 1) * ITEMS_PER_PAGE + 1
}

export function readSearchUrl(url: URL): SearchQuery {
  const query = url.searchParams.get('q')?.trim() ?? ''
  const start = url.searchParams.get('start')
  const value = start ?? url.hash.slice(1)
  const number = /^\d+$/.test(value) ? Number(value) : 0
  const offset = start === null ? startOfPage(number) : number
  const valid = offset > 0 && offset <= startOfPage(MAX_SEARCH_PAGE)
  return { q: query, start: valid ? offset : 1 }
}

export function searchUrl(query: SearchQuery): string {
  return query.q ? `/search/${toQuery(query)}` : '/search/'
}

export function localResultUrl(path: string): string | undefined {
  // Browsers treat backslashes as slashes and remove tabs and newlines before URL parsing.
  if (!path.startsWith('/') || path.startsWith('//') || /[\\\t\n\r]/.test(path)) return undefined
  return path
}
