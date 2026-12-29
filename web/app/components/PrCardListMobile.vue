<script setup lang="ts">
import type { PrListItem } from '../types/api'
import { artifactMeta, blockerMeta, checkMeta, reviewMeta, type UiMeta } from '../composables/useFormat'
import StatusChip from './StatusChip.vue'

defineProps<{ items: readonly PrListItem[]; cursorId?: string | null }>()
const emit = defineEmits<{ select: [id: string]; cursor: [id: string] }>()

const DUAL: UiMeta = { label: 'Both roles', icon: 'lucide:users', tone: 'accent' }
</script>

<template>
  <ul v-if="items.length" class="list" aria-label="Pull requests">
    <li v-for="item in items" :key="item.id">
      <button type="button" class="row" :data-row-id="item.id" :aria-current="cursorId === item.id ? 'true' : undefined" @focus="emit('cursor', item.id)" @click="emit('select', item.id)">
        <span class="line">
          <span class="mono">{{ item.repo_full_name }} #{{ item.number }}</span>
          <span v-if="item.unread" class="chip">&#9679; Unread</span>
          <span v-if="item.pinned" class="chip">Pinned</span>
          <StatusChip v-if="item.roles.length > 1" :meta="DUAL" />
        </span>
        <span class="line title">{{ item.title }}</span>
        <span class="line">
          <span class="mono author">{{ item.author_login }}{{ item.author_is_bot ? ' (bot)' : '' }}</span>
          <StatusChip :meta="reviewMeta(item)" />
          <StatusChip :meta="checkMeta(item.check_state)" />
          <StatusChip v-if="item.artifact_freshness !== 'empty'" :meta="artifactMeta(item.artifact_freshness)" />
        </span>
        <span class="line">
          <StatusChip :meta="blockerMeta(item.triage.primary_blocker)" />
          <span class="action">{{ item.triage.action_label || 'No action suggested' }}</span>
        </span>
      </button>
    </li>
  </ul>
  <p v-else class="empty">No pull requests match these filters</p>
</template>

<style scoped>
.list { display: flex; flex-direction: column; gap: var(--wl-space-4); margin: 0; padding: 0; list-style: none; }
.list li { min-width: 0; border-bottom: 1px solid var(--prh-border); }
.row { display: flex; flex-direction: column; gap: var(--wl-space-4); width: 100%; min-width: 0; padding: var(--wl-space-12); text-align: left; background: none; color: inherit; border: 1px solid transparent; border-radius: var(--wl-radius); cursor: pointer; }
.row[aria-current="true"] { border-color: var(--queue-color); }
.row:hover { background: var(--prh-surface); }
.row:focus-visible { outline: 2px solid currentColor; outline-offset: -1px; }
.line { display: flex; flex-wrap: wrap; align-items: center; gap: var(--wl-space-4) var(--wl-space-8); min-width: 0; font-size: 12px; overflow-wrap: anywhere; }
.title { font-size: 14px; font-weight: 600; }
.mono { font-family: var(--prh-mono, ui-monospace, monospace); overflow-wrap: anywhere; }
.author { color: var(--prh-muted); }
.chip { padding: 1px 6px; border: 1px solid var(--prh-border); border-radius: var(--wl-radius-full); font-size: 11px; white-space: nowrap; }
.action { overflow-wrap: anywhere; }
.empty { margin: 4px 0; font-size: 13px; color: var(--prh-muted); }
</style>
