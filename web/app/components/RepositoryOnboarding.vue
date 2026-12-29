<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import type { AuthStatusResponse } from '../types/api'
import RepositoryPicker from './RepositoryPicker.vue'

const props = defineProps<{ status: AuthStatusResponse, syncing: boolean, busy: boolean, error: string | null, statusError: string | null }>()
const emit = defineEmits<{ retry: [], refresh: [], saved: [], conflict: [], logout: [], disconnect: [] }>()
const confirmingDisconnect = ref(false)
const discovered = ref(false)
const picker = ref<InstanceType<typeof RepositoryPicker> | null>(null)
let refreshAfterSync = false
watch(() => [props.syncing, props.statusError], () => {
  if (props.syncing && discovered.value) refreshAfterSync = true
  if (!props.syncing && !props.statusError) {
    if (!discovered.value) discovered.value = true
    else if (refreshAfterSync) {
      refreshAfterSync = false
      void nextTick(() => picker.value?.refresh())
    }
  }
}, { immediate: true })
</script>

<template>
  <main class="onboarding">
    <h1>Choose repositories</h1>
    <p>Choose which repositories to sync for pull requests and issues.</p>
    <p v-if="error" role="alert">{{ error }}</p>
    <div v-if="statusError" role="alert">{{ statusError }} <WlButton size="sm" @click="emit('refresh')">Retry status</WlButton></div>
    <div v-if="syncing" role="status" aria-busy="true">Discovering repositories…</div>
    <div v-else-if="status.sync_error" role="alert">
      Repository discovery may be incomplete: {{ status.sync_error }}. You can select the repositories found so far or use automatic coverage, which may also be incomplete.
      <WlButton size="sm" :disabled="busy" @click="emit('retry')">Retry discovery</WlButton>
    </div>
    <RepositoryPicker v-if="discovered" v-show="!syncing && !statusError" ref="picker" :initial="true" :generation="status.selection_generation" @saved="emit('saved')" @conflict="emit('conflict')" @retry="emit('retry')" />
    <div class="actions">
      <WlButton v-if="status.local_auth_required" size="sm" :disabled="busy" @click="emit('logout')">Sign out</WlButton>
      <WlButton v-if="!confirmingDisconnect" size="sm" :disabled="busy" @click="confirmingDisconnect = true">Disconnect GitHub</WlButton>
      <template v-else>
        <span>Disconnect GitHub and delete locally stored data?</span>
        <WlButton size="sm" :disabled="busy" @click="emit('disconnect')">Confirm disconnect</WlButton>
        <WlButton size="sm" :disabled="busy" @click="confirmingDisconnect = false">Cancel</WlButton>
      </template>
    </div>
  </main>
</template>

<style scoped>
.onboarding { display: grid; gap: var(--wl-space-16); max-width: 880px; margin: auto; padding: var(--wl-space-16); }
.onboarding h1, .onboarding p { margin: 0; }
.actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--wl-space-8); }
</style>
