export interface SearchQuery {
  q: string
  start: number
}

export interface SearchResult {
  link: string
  htmlTitle: string
  htmlFormattedUrl: string
  htmlSnippet: string
}

export interface GoogleSearch {
  searchInformation: {
    totalResults: string
    formattedTotalResults: string
    formattedSearchTime: string
  }
  items?: SearchResult[]
}
