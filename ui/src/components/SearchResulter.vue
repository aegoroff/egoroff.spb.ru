<template>
  <dl>
    <div v-for="item in items" :key="item.kind + ':' + item.url">
      <dt>
        <a :href="localResultUrl(item.url)">{{ item.title.trim() || item.url }}</a>
        <div class="text-muted small">{{ labels[item.kind] }} · {{ item.url }}</div>
      </dt>
      <dd class="small">
        <template v-for="(part, index) in item.snippet" :key="index"><mark v-if="part.matched">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template>
      </dd>
    </div>
  </dl>
</template>

<script setup lang="ts">
import type { SearchResult } from '@/models/search'
import { localResultUrl } from '@/searchUrl'

defineProps<{
  items: readonly SearchResult[]
}>()

const labels: Record<SearchResult['kind'], string> = {
  post: 'Блог',
  apache: 'Документация Apache',
  download: 'Загрузка',
  page: 'Страница',
}
</script>
