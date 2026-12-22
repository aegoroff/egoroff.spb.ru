<template>
  <div>
    <form class="d-flex mb-3" role="search" @submit.prevent="navigate({ q: localQuery.trim(), start: 1 })">
      <div class="row w-100">
        <div class="col-8">
          <input
            id="search-control"
            v-model="localQuery"
            type="search"
            class="form-control w-100"
            aria-label="Поиск по сайту"
            placeholder="Введите текст для поиска"
            maxlength="200"
            required
          >
        </div>
        <div class="col">
          <button class="btn btn-primary" type="submit">
            <FontAwesomeIcon icon="search" /> Искать
          </button>
        </div>
      </div>
    </form>

    <div role="status" class="mb-3">
      <span v-if="state.kind === 'loading'">Поиск…</span>
      <span v-else-if="state.kind === 'invalid'">Измените запрос: нужно от 1 до 16 слов и не больше 200 символов.</span>
      <span v-else-if="state.kind === 'unready'">Индекс поиска пока недоступен. Попробуйте позже.</span>
      <span v-else-if="state.kind === 'error'">Не удалось выполнить поиск.</span>
      <span v-else-if="state.kind === 'empty'">{{ state.result.total > 0 ? 'На этой странице нет результатов.' : 'Ничего не найдено.' }}</span>
      <span v-else-if="state.kind === 'success'" class="text-muted">
        Результатов: {{ formatNumber(state.result.total) }} ({{ formatNumber(state.result.elapsed_ms) }} мс)
      </span>
    </div>
    <button v-if="state.kind === 'unready' || state.kind === 'error'" class="btn btn-outline-primary" type="button" @click="load(requested)">
      Повторить поиск
    </button>
    <SearchResulter v-if="state.kind === 'success'" :items="state.result.items" />

    <nav v-if="pageLinks.length" aria-label="Страницы результатов поиска">
      <ul class="pagination flex-wrap">
        <li v-for="link in pageLinks" :key="link.label" class="page-item" :class="{ active: link.current }">
          <span v-if="link.current" class="page-link" aria-current="page">{{ link.label }}</span>
          <a v-else class="page-link" :href="searchUrl(link.query)" @click.left.exact.prevent="navigate(link.query)">{{ link.label }}</a>
        </li>
      </ul>
    </nav>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { FontAwesomeIcon } from '@fortawesome/vue-fontawesome'
import type { SearchQuery } from '@/models/search'
import SearchService from '@/services/SearchService'
import SearchResulter from '@/components/SearchResulter.vue'
import { useSiteSearch } from '@/composables/useSiteSearch'
import { MAX_SEARCH_PAGE, readSearchUrl, searchUrl, startOfPage } from '@/searchUrl'

const requested = ref(readSearchUrl(new URL(window.location.href)))
const localQuery = ref(requested.value.q)
const service = new SearchService()
const { state, load, cancel } = useSiteSearch((query, signal) => service.search(query, signal))
const formatNumber = new Intl.NumberFormat('ru-RU').format

const pageLinks = computed(() => {
  if (state.value.kind !== 'success' && state.value.kind !== 'empty') return []
  const { page } = state.value.result
  const pages = Math.min(state.value.result.pages, MAX_SEARCH_PAGE)
  if (pages <= 1 && page <= 1) return []

  const link = (label: string, target: number, current = false) => ({
    label,
    current,
    query: { q: requested.value.q, start: startOfPage(target) },
  })
  const links = []
  const center = Math.min(page, pages)
  if (page > 1) links.push(link('Назад', Math.max(1, Math.min(page - 1, pages))))
  for (let target = Math.max(1, center - 2); target <= Math.min(pages, center + 2); target++) {
    links.push(link(String(target), target, page === target))
  }
  if (page < pages) links.push(link('Вперёд', page + 1))
  return links
})

function search(query: SearchQuery): void {
  requested.value = query
  localQuery.value = query.q
  void load(query)
}

function navigate(query: SearchQuery): void {
  const url = searchUrl(query)
  if (url !== window.location.pathname + window.location.search + window.location.hash) {
    window.history.pushState(null, '', url)
  }
  search(query)
}

function followLocation(): void {
  search(readSearchUrl(new URL(window.location.href)))
}

onMounted(() => {
  window.addEventListener('popstate', followLocation)
  followLocation()
})
onUnmounted(() => {
  window.removeEventListener('popstate', followLocation)
  cancel()
})
</script>
