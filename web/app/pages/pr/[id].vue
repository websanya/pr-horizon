<script setup lang="ts">
import { onMounted } from 'vue'

const route = useRoute()

onMounted(async () => {
  const raw = route.params.id
  const id = Array.isArray(raw) ? raw[0] : raw
  await navigateTo({ path: '/', query: id ? { pr: id } : {} }, { replace: true })
})
</script>

<template>
  <p role="status">Opening pull request</p>
</template>
