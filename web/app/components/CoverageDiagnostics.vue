<script setup lang="ts">
import type { CoverageIssue } from '../types/api'

defineProps<{ issues: CoverageIssue[], omitted: number }>()
</script>

<template>
  <details class="coverage">
    <summary>Coverage is partial. View details</summary>
    <p>Some repositories, pull requests or issues may be missing. This report describes the last sync attempt.</p>
    <ul v-if="issues.length" class="issues" tabindex="0" aria-label="Coverage issues">
      <li v-for="(issue, index) in issues" :key="index">
        <strong>{{ issue.stage }}</strong><template v-if="issue.repository"> · {{ issue.repository }}</template><template v-if="issue.pr_number !== null"> · PR #{{ issue.pr_number }}</template><template v-if="issue.field"> · {{ issue.field }}</template>
        <div>{{ issue.reason }} <span v-if="issue.count > 1">({{ issue.count }} occurrences)</span></div>
      </li>
    </ul>
    <p v-if="omitted > 0">{{ omitted }} additional occurrence{{ omitted === 1 ? '' : 's' }} omitted from this report.</p>
    <p v-if="!issues.length && !omitted">Details are unavailable for this sync.</p>
  </details>
</template>

<style scoped>
.coverage { margin: var(--wl-space-4) var(--wl-space-16); padding: var(--wl-space-8) var(--wl-space-12); border: 1px solid var(--wl-border); border-radius: var(--wl-radius); background: var(--wl-bg-raised); color: var(--wl-text); overflow-wrap: anywhere; }
summary { cursor: pointer; }
.coverage p { margin: var(--wl-space-8) 0 0; }
.issues { margin: var(--wl-space-8) 0 0; padding-inline-start: var(--wl-space-24); display: grid; gap: var(--wl-space-8); max-height: calc(5 * var(--wl-space-64)); overflow-y: auto; overscroll-behavior: contain; }
</style>
