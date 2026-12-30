<script setup lang="ts">
import { computed } from 'vue'

const props = defineProps<{
  variant: 'hero' | 'clear'
  dark: boolean
}>()

const src = computed(() => {
  const theme = props.dark ? 'night' : 'cloud'
  return props.variant === 'clear'
    ? `/illustrations/horizon-${theme}-clear.svg`
    : `/illustrations/horizon-${theme}.svg`
})
</script>

<template>
  <img :src="src" alt="" aria-hidden="true" decoding="async" class="horizon-scene-img" :class="variant" />
</template>

<style scoped>
.horizon-scene-img {
  display: block;
  max-width: 100%;
  height: auto;
  pointer-events: none;
  user-select: none;
}
.hero {
  width: min(380px, 100%);
  aspect-ratio: 760 / 228;
  object-fit: cover;
}
.clear {
  width: min(420px, 100%);
  aspect-ratio: 760 / 228;
  object-fit: cover;
}
@media (max-width: 767px) {
  .hero {
    width: min(260px, 100%);
  }
}
</style>
