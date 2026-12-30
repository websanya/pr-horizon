<script setup lang="ts">
import { useId } from 'vue'

withDefaults(defineProps<{
  size?: number
}>(), {
  size: 28,
})

const gradId = useId()
</script>

<template>
  <svg
    class="horizon-mark"
    aria-hidden="true"
    focusable="false"
    :width="size"
    :height="size"
    viewBox="0 0 36 36"
    fill="none"
  >
    <defs>
      <linearGradient :id="gradId" x1="0" x2="0.35" y1="0" y2="1">
        <stop stop-color="#ffb747" />
        <stop offset="1" stop-color="#ff6d5f" />
      </linearGradient>
    </defs>
    <path d="M5 18a13 13 0 1 1 26 0C23 22 17 10 5 18" :fill="`url(#${gradId})`" />
    <path d="M2 21c13-11 20 7 32-2a15 15 0 0 1-3.1 7c-11 6-16-9-27.4 0z" fill="#85CED1" />
    <path d="M5.2 28c10.2-6 15.4 6 22.8 1.4A15.7 15.7 0 0 1 5.2 28" class="horizon-mark-wave" />
  </svg>
</template>

<style scoped>
.horizon-mark {
  display: block;
  flex: none;
}
.horizon-mark-wave {
  fill: var(--h-brand-wave, #087179);
}
</style>
