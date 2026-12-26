<script setup lang="ts">
import { computed } from 'vue'
import { safeExternalUrl } from '../composables/useFormat'

const props = defineProps<{ url: string | null | undefined; label: string }>()
const href = computed(() => safeExternalUrl(props.url))
</script>

<template>
  <a v-if="href" class="prh-link" :href="href" target="_blank" rel="noopener noreferrer">{{ label }}</a>
  <span v-else class="prh-link-off">{{ label }} (link unavailable)</span>
</template>

<style scoped>
.prh-link { color: inherit; text-decoration: underline; text-underline-offset: 2px; }
.prh-link-off { opacity: 0.7; }
</style>
