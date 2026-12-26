<script setup lang="ts">
import { WlToast } from 'legato-ui'
</script>

<template>
  <NuxtPwaManifest />
  <NuxtRouteAnnouncer />
  <a class="prh-skip-link" href="#main-content">Skip to main content</a>
  <div id="main-content" tabindex="-1" class="prh-safe-top prh-safe-bottom">
    <NuxtPage />
  </div>
  <WlToast position="bottom-center" />
</template>
