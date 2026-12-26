<script setup lang="ts">
import type { PrListItem } from '../types/api'
import { artifactMeta, blockerMeta, checkMeta, type UiMeta } from '../composables/useFormat'
import StatusChip from './StatusChip.vue'

defineProps<{ items: readonly PrListItem[] }>()
const emit = defineEmits<{ select: [id: string] }>()

const DUAL: UiMeta = { label: 'Both roles', icon: 'lucide:users', tone: 'accent' }

function reviewMeta(pr: PrListItem): UiMeta {
  if (pr.changes_requested > 0) return { ...blockerMeta('changes_requested'), label: 'Changes' }
  if (pr.approvals > 0) return { label: `${pr.approvals} approved`, icon: 'lucide:circle-check', tone: 'success' }
  return { label: 'No review', icon: 'lucide:eye', tone: 'neutral' }
}
</script>

<template>
  <WlVirtualList
    :items="items"
    :item-height="112"
    height="calc(100dvh - 280px)"
    item-key="id"
    aria-label="Pull requests"
    empty-message="No pull requests match these filters"
  >
    <template #default="{ item }">
      <button type="button" class="card" @click="emit('select', item.id)">
        <span class="line">
          <span class="mono">{{ item.repo_full_name }} #{{ item.number }}</span>
          <span v-if="item.unread">● Unread</span>
          <StatusChip v-if="item.roles.length > 1" :meta="DUAL" />
        </span>
        <span class="line title">{{ item.title }}</span>
        <span class="line">
          <StatusChip :meta="reviewMeta(item)" />
          <StatusChip :meta="checkMeta(item.check_state)" />
          <StatusChip :meta="artifactMeta(item.artifact_freshness)" />
        </span>
        <span class="line">
          <StatusChip :meta="blockerMeta(item.triage.primary_blocker)" />
          <span class="action">{{ item.triage.action_label || 'No action suggested' }}</span>
        </span>
      </button>
    </template>
  </WlVirtualList>
</template>

<style scoped>
.card { display: flex; flex-direction: column; justify-content: center; gap: 2px; width: 100%; height: 108px; overflow: hidden; padding: 4px 12px; text-align: left; background: none; color: inherit; border: 0; border-bottom: 1px solid color-mix(in srgb, currentColor 18%, transparent); cursor: pointer; }
.line { display: flex; align-items: center; gap: 6px; min-width: 0; overflow: hidden; white-space: nowrap; font-size: 12px; }
.title { display: block; text-overflow: ellipsis; font-size: 14px; font-weight: 600; }
.mono { font-family: var(--prh-mono, ui-monospace, monospace); overflow: hidden; text-overflow: ellipsis; }
.action { overflow: hidden; text-overflow: ellipsis; }
</style>
