<script setup lang="ts">
import type { UiMeta } from '../composables/useFormat'

defineProps<{ meta: UiMeta; label?: string }>()
</script>

<template>
  <WlTag :tone="meta.tone" :icon="meta.icon" size="sm" density="compact">{{ label ?? meta.label }}</WlTag>
</template>
