<script setup lang="ts">
import { computed } from 'vue'
import type { PrListItem } from '../types/api'

const props = defineProps<{ visible: boolean; kind: 'inbox' | 'pulls' | 'issues'; items: readonly PrListItem[] }>()
const emit = defineEmits<{
  'update:visible': [visible: boolean]
  command: [command: 'kind-inbox' | 'kind-pulls' | 'kind-issues' | 'maintainer' | 'mine' | 'theme' | 'scopes' | 'analytics' | 'sync']
  jump: [id: string]
}>()

const COMMANDS = [
  { id: 'kind-inbox', label: 'Show Inbox' },
  { id: 'kind-pulls', label: 'Show Pull requests' },
  { id: 'kind-issues', label: 'Show Issues' },
  { id: 'maintainer', label: 'Switch to Maintainer' },
  { id: 'mine', label: 'Switch to My PRs' },
  { id: 'theme', label: 'Toggle theme' },
  { id: 'scopes', label: 'Open Scopes' },
  { id: 'analytics', label: 'Toggle Analytics' },
  { id: 'sync', label: 'Trigger sync' },
] as const

function entry(id: string, label: string) {
  return { id, key: id, value: id, label }
}

const groups = computed(() => [
  {
    id: 'commands',
    key: 'commands',
    label: 'Commands',
    items: COMMANDS.map((c) => entry(c.id, c.id === 'mine' && props.kind === 'issues' ? 'Switch to My Issues' : c.label)),
  },
  ...(props.kind === 'pulls' ? [{
    id: 'prs',
    key: 'prs',
    label: 'Jump to pull request',
    items: props.items.map((pr) => entry(`pr:${pr.id}`, `${pr.repo_full_name} #${pr.number} ${pr.title}`)),
  }] : []),
])

function labelOf(item: object): string {
  return 'label' in item && typeof item.label === 'string' ? item.label : ''
}

function onSelect(item: object): void {
  if (!('id' in item) || typeof item.id !== 'string') return
  const id = item.id
  emit('update:visible', false)
  if (id.startsWith('pr:')) {
    // Stale PR ids must not jump while Issues is the active kind.
    if (props.kind === 'pulls') emit('jump', id.slice(3))
    return
  }
  const command = COMMANDS.find((c) => c.id === id)
  if (command) emit('command', command.id)
}
</script>

<template>
  <WlCommandPalette
    :visible="visible"
    :groups="groups"
    :placeholder="kind === 'pulls' ? 'Type a command or pull request' : 'Type a command'"
    empty-text="No matches"
    aria-label="Command palette"
    @update:visible="(value: boolean) => emit('update:visible', value)"
    @select="onSelect"
  >
    <template #item="{ item }">{{ labelOf(item) }}</template>
  </WlCommandPalette>
</template>
