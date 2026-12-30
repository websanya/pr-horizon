<script lang="ts">
import type { DependencyKind } from '../types/api'
import type { UiMeta } from '../composables/useFormat'

export const DEPENDENCY_KINDS: Record<DependencyKind, UiMeta> = {
  verified: { label: 'Verified', icon: 'lucide:circle-check', tone: 'success' },
  branch_heuristic: { label: 'Branch heuristic', icon: 'lucide:circle-help', tone: 'warning' },
  cycle: { label: 'Cycle', icon: 'lucide:circle-alert', tone: 'danger' },
  deleted_branch: { label: 'Deleted or missing branch', icon: 'lucide:circle-x', tone: 'danger' },
  invisible_parent: { label: 'Invisible parent', icon: 'lucide:circle-minus', tone: 'neutral' },
}

const UNKNOWN_DEP: UiMeta = { label: 'Unknown dependency', icon: 'lucide:circle-help', tone: 'neutral' }

function depMeta(kind: DependencyKind): UiMeta {
  return DEPENDENCY_KINDS[kind] ?? UNKNOWN_DEP
}
</script>

<script setup lang="ts">
import { computed } from 'vue'
import type { DependencyEdgeItem } from '../types/api'
import StatusChip from './StatusChip.vue'

const props = defineProps<{ prId: string; prLabel: string; edges: DependencyEdgeItem[] }>()
const emit = defineEmits<{ 'open-pr': [id: string] }>()

const upstream = computed(() => props.edges.filter((edge) => edge.pr_id === props.prId))
const downstream = computed(() => props.edges.filter((edge) => edge.parent_pr_id === props.prId))

function openParent(edge: DependencyEdgeItem): void {
  if (edge.parent_pr_id) emit('open-pr', edge.parent_pr_id)
}
</script>

<template>
  <div v-if="edges.length" class="graph" role="group" :aria-label="`Dependency graph for ${prLabel}`">
    <section aria-label="Upstream parents">
      <h4>Upstream parents</h4>
      <ul>
        <li v-for="edge in upstream" :key="edge.id" class="node" :class="{ unverified: edge.kind !== 'verified' }">
          <button
            v-if="edge.parent_pr_id"
            type="button"
            :aria-label="`Open parent ${edge.parent_label}`"
            @click="openParent(edge)"
          >{{ edge.parent_label }}</button>
          <span v-else>{{ edge.parent_label }}</span>
          <StatusChip :meta="depMeta(edge.kind)" />
          <span class="muted">{{ edge.evidence }}</span>
        </li>
        <li v-if="!upstream.length" class="muted">None</li>
      </ul>
    </section>
    <span class="arrow" aria-hidden="true">→</span>
    <section aria-label="Current pull request">
      <h4>Current PR</h4>
      <div class="node current" aria-current="true">{{ prLabel }}</div>
    </section>
    <span class="arrow" aria-hidden="true">→</span>
    <section aria-label="Downstream dependents">
      <h4>Downstream dependents</h4>
      <ul>
        <li v-for="(edge, index) in downstream" :key="edge.id" class="node" :class="{ unverified: edge.kind !== 'verified' }">
          <button
            type="button"
            :aria-label="`Open Dependent PR ${index + 1}`"
            @click="emit('open-pr', edge.pr_id)"
          >Dependent PR {{ index + 1 }}</button>
          <StatusChip :meta="depMeta(edge.kind)" />
          <span class="muted">{{ edge.evidence }}</span>
        </li>
        <li v-if="!downstream.length" class="muted">None</li>
      </ul>
    </section>
  </div>
</template>

<style scoped>
.graph { display: grid; grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr) auto minmax(0, 1fr); gap: 8px; align-items: center; margin-bottom: 10px; }
h4 { margin: 0 0 6px; font-size: 12px; }
ul { list-style: none; padding: 0; margin: 0; display: grid; gap: 6px; }
.node { display: grid; gap: 4px; justify-items: start; border: 1px solid var(--prh-border-control); background: var(--prh-surface); border-radius: 8px; padding: 8px; overflow-wrap: anywhere; }
.unverified { border-style: dashed; }
.current { border-width: 2px; border-color: currentColor; font-weight: 600; }
button { background: none; border: 0; padding: 0; color: inherit; font: inherit; text-align: left; text-decoration: underline; cursor: pointer; }
.muted { color: var(--prh-muted); font-size: 12px; }
.arrow { justify-self: center; }
@media (max-width: 639px) {
  .graph { grid-template-columns: minmax(0, 1fr); }
  .arrow { transform: rotate(90deg); }
}
</style>
