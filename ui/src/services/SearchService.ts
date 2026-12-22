import axios from "axios";
import type { GoogleSearch, SearchQuery } from "@/models/search";
import { toQuery } from "@/util";

export default class SearchService {
  public async search(query: SearchQuery): Promise<GoogleSearch> {
    const response = await axios.get<GoogleSearch>(`/api/v2/search/${toQuery(query)}`);
    return response.data;
  }
}
