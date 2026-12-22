import axios from 'axios'
import type { SearchQuery, SearchResponse } from '@/models/search'
import { toQuery } from '@/util'

export default class SearchService {
  public async search(query: SearchQuery, signal: AbortSignal): Promise<SearchResponse> {
    const response = await axios.get<SearchResponse>(`/api/v2/search/${toQuery(query)}`, {
      signal,
      timeout: 15_000,
    })
    return response.data
  }
}
