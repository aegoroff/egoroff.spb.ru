export interface SearchQuery {
  q: string
  start: number
}

export interface SearchResult {
  kind: 'post' | 'apache' | 'download' | 'page'
  url: string
  title: string
  snippet: Array<{ text: string; matched: boolean }>
}

export interface SearchResponse {
  total: number
  page: number
  pages: number
  elapsed_ms: number
  items: SearchResult[]
}
