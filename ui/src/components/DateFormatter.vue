<template>
  <span itemprop="datePublished" :class="{ 'post-date': format !== 'relative' }">{{ formatted }}</span>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { formatDate } from '@/util'
import type { DateFormat } from '@/util'

const props = defineProps<{
  date: string
  format: DateFormat
}>()

const formatted = computed(() => formatDate(props.date, props.format))
</script>
