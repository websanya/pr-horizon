<script lang="ts">
import type { DependencyKind } from '../types/api'
import type { UiMeta } from '../composables/useFormat'

export const DEPENDENCY_KINDS: Record<DependencyKind, UiMeta> = {
  verified: { label: 'Verified', icon: 'lucide:circle-check', tone: 'success' },
  native_stack: { label: 'GitHub stack', icon: 'lucide:layers', tone: 'success' },
  closed_parent: { label: 'Closed parent', icon: 'lucide:circle-x', tone: 'danger' },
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
import type { DependencyEdgeItem, PrStackLayerItem, PrStackSummary } from '../types/api'
import StatusChip from './StatusChip.vue'

const props = defineProps<{
  prId: string
  prLabel: string
  edges: DependencyEdgeItem[]
  stack?: PrStackSummary | null
  stackLayers?: PrStackLayerItem[]
}>()
const emit = defineEmits<{ 'open-pr': [id: string] }>()

const upstream = computed(() => props.edges.filter((edge) => edge.pr_id === props.prId))
const downstream = computed(() => props.edges.filter((edge) => edge.parent_pr_id === props.prId))

function isVerified(edge: DependencyEdgeItem): boolean {
  return edge.kind === 'verified' || edge.kind === 'native_stack' || edge.kind === 'closed_parent'
}

function openParent(edge: DependencyEdgeItem): void {
  if (edge.parent_pr_id) emit('open-pr', edge.parent_pr_id)
}

const INCOMPLETE_STACK: UiMeta = { label: 'Incomplete stack data', icon: 'lucide:alert-triangle', tone: 'warning' }
const BLOCKED_STACK: UiMeta = { label: 'Blocked by lower layer', icon: 'lucide:circle-alert', tone: 'danger' }

const STACK_STATES: Record<string, UiMeta> = {
  open: { label: 'Open', icon: 'lucide:git-pull-request', tone: 'success' },
  merged: { label: 'Merged', icon: 'lucide:git-merge', tone: 'success' },
  closed: { label: 'Closed', icon: 'lucide:circle-x', tone: 'danger' },
}

function stackStateMeta(state: string): UiMeta {
  return STACK_STATES[state.toLowerCase()] ?? { label: state || 'Unknown state', icon: 'lucide:circle-help', tone: 'neutral' }
}

function isCurrentLayer(layer: PrStackLayerItem): boolean {
  return layer.pr_id !== null && layer.pr_id === props.prId
}

function openLayer(layer: PrStackLayerItem): void {
  if (layer.pr_id && layer.pr_id !== props.prId) emit('open-pr', layer.pr_id)
}
</script>

<template>
  <div
    v-if="edges.length || stack || stackLayers?.length"
    class="stack-root"
    role="group"
    :aria-label="`Dependency graph for ${prLabel}`"
  >
    <div v-if="stack" class="stack-header">
      <strong>Stack #{{ stack.stack_number }}</strong>
      <span class="muted">trunk {{ stack.trunk_ref }}</span>
      <span class="muted">Layer {{ stack.position }} of {{ stack.size }}</span>
      <StatusChip v-if="stack.incomplete" :meta="INCOMPLETE_STACK" />
      <StatusChip v-if="stack.blocked_by_lower_layer" :meta="BLOCKED_STACK" />
    </div>
    <ol v-if="stackLayers?.length" class="layers">
      <li
        v-for="layer in stackLayers"
        :key="layer.pr_number"
        class="layer"
        :class="{ current: isCurrentLayer(layer) }"
        :aria-current="isCurrentLayer(layer) ? 'true' : undefined"
      >
        <span>{{ layer.position }}.</span>
        <button
          v-if="layer.pr_id && layer.pr_id !== prId"
          type="button"
          :aria-label="`Open stack PR #${layer.pr_number}`"
          @click="openLayer(layer)"
        >#{{ layer.pr_number }}</button>
        <span v-else>#{{ layer.pr_number }}</span>
        <StatusChip :meta="stackStateMeta(layer.state)" />
        <span v-if="layer.draft" class="muted">Draft</span>
        <code v-if="layer.head_ref">{{ layer.head_ref }}</code>
      </li>
    </ol>
    <div class="graph">
      <section aria-label="Upstream parents">
        <h4>Upstream parents</h4>
        <ul>
          <li v-for="edge in upstream" :key="edge.id" class="node" :class="{ unverified: !isVerified(edge) }">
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
          <li v-for="(edge, index) in downstream" :key="edge.id" class="node" :class="{ unverified: !isVerified(edge) }">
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
  </div>
</template>

<style scoped>
.stack-root { display: grid; gap: 8px; margin-bottom: 10px; }
.stack-header { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; border: 1px solid var(--prh-border); background: var(--prh-surface); border-radius: 8px; padding: 8px; overflow-wrap: anywhere; }
.layers { list-style: none; padding: 0; margin: 0; display: grid; gap: 6px; }
.layer { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; border: 1px solid var(--prh-border-control); background: var(--prh-surface); border-radius: 8px; padding: 6px 8px; overflow-wrap: anywhere; }
.layer.current { border-width: 2px; border-color: currentColor; font-weight: 600; }
.graph { display: grid; grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr) auto minmax(0, 1fr); gap: 8px; align-items: center; }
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
