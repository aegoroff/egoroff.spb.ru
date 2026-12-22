<template>
  <dl>
    <div v-for="item in items" :key="item.link">
      <dt>
        <a :href="item.link" v-html="item.htmlTitle"></a><br/>
        <span class="text-muted small" v-html="item.htmlFormattedUrl"></span>
      </dt>
      <dd class="small" v-html="item.htmlSnippet"></dd>
    </div>
  </dl>
</template>

<script setup lang="ts">
import type { SearchResult } from '@/models/search'

defineProps<{
  items: SearchResult[]
}>()
</script>
