<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import type { ECharts } from 'echarts/core'
import type { AnalyticsResponse, BlockerKind, PrView } from '../types/api'
import { blockerMeta, formatAgeBucket } from '../composables/useFormat'
import { usePrApi } from '../composables/usePrApi'

const props = defineProps<{ expanded: boolean; theme: string; revision: number; view: PrView }>()
const emit = defineEmits<{
  'update:expanded': [expanded: boolean]
  'select-cell': [repoFullName: string, blocker: BlockerKind]
}>()

type ChartOption = Parameters<ECharts['setOption']>[0]

const api = usePrApi()
const data = ref<AnalyticsResponse | null>(null)
const error = ref<string | null>(null)
const table = ref(false)
const DAY_OPTIONS = [30, 90, 365] as const
const days = ref<30 | 90 | 365>(90)
const root = ref<HTMLElement | null>(null)
const agingEl = ref<HTMLElement | null>(null)
const heatEl = ref<HTMLElement | null>(null)
const flowEl = ref<HTMLElement | null>(null)

let charts: ECharts[] = []
let observer: ResizeObserver | null = null
let generation = 0
let controller: AbortController | null = null

const viewLabel = computed(() => (props.view === 'mine' ? 'My PRs' : 'Maintainer'))
const countField = computed(() => props.view === 'mine' ? 'mine_count' : 'maintainer_count')
const hasQueueCounts = computed(() => data.value?.heatmap.every((cell) => Number.isInteger(cell[countField.value])))
const viewCells = computed(() => {
  if (!hasQueueCounts.value) return []
  const field = countField.value
  return (data.value?.heatmap ?? [])
    .map((cell) => ({ repo_full_name: cell.repo_full_name, blocker: cell.blocker, active: cell[field] }))
    .filter((cell) => cell.active > 0)
})
const repos = computed(() => [...new Set(viewCells.value.map((c) => c.repo_full_name))])
const blockers = computed(() => [...new Set(viewCells.value.map((c) => c.blocker))])
const heatMax = computed(() => Math.max(1, ...viewCells.value.map((c) => c.active)))
// Keep the canvas bounded for large accounts. The table always shows exact counts.
const maxLabeledRows = 40
const heatStyle = computed(() => ({ '--rows': Math.min(repos.value.length, maxLabeledRows) }))

async function loadCharts() {
  const [core, chartTypes, components, renderers] = await Promise.all([
    import('echarts/core'),
    import('echarts/charts'),
    import('echarts/components'),
    import('echarts/renderers'),
  ])
  core.use([
    chartTypes.BarChart, chartTypes.LineChart, chartTypes.HeatmapChart,
    components.GridComponent, components.TooltipComponent, components.LegendComponent,
    components.VisualMapComponent, renderers.CanvasRenderer,
  ])
  return core
}

function disposeCharts(): void {
  observer?.disconnect()
  observer = null
  charts.forEach((chart) => chart.dispose())
  charts = []
}

async function render(): Promise<void> {
  const run = ++generation
  disposeCharts()
  if (!props.expanded || table.value || !data.value) return
  let core: Awaited<ReturnType<typeof loadCharts>>
  try {
    core = await loadCharts()
  } catch {
    error.value = 'Charts could not be loaded. Use the table view.'
    return
  }
  await nextTick()
  if (run !== generation || !root.value || !data.value) return

  const d = data.value
  const color = getComputedStyle(root.value).color
  const base = {
    animation: false,
    textStyle: { color },
    tooltip: { renderMode: 'richText' as const },
  }
  const axisLabel = { color }
  const legend = { top: 0, textStyle: { color } }
  const grid = { left: 8, right: 8, top: 36, bottom: 8, containLabel: true }

  const draw = (el: HTMLElement | null, option: ChartOption): ECharts | null => {
    if (!el) return null
    const chart = core.init(el)
    chart.setOption(option)
    charts.push(chart)
    return chart
  }

  draw(agingEl.value, {
    ...base, legend, grid,
    xAxis: { type: 'category', data: d.aging.map((a) => formatAgeBucket(a.bucket)), axisLabel },
    yAxis: { type: 'value', minInterval: 1, axisLabel },
    series: [
      { name: 'Active', type: 'bar', stack: 'age', data: d.aging.map((a) => a.active) },
      { name: 'Waiting', type: 'bar', stack: 'age', data: d.aging.map((a) => a.waiting) },
      { name: 'Drafts', type: 'bar', stack: 'age', data: d.aging.map((a) => a.drafts) },
    ],
  })
  const heat = draw(heatEl.value, {
    ...base,
    grid: { ...grid, top: 8, bottom: 48 },
    xAxis: { type: 'category', data: blockers.value.map((b) => blockerMeta(b).label), axisLabel: { color, rotate: 30 } },
    yAxis: { type: 'category', data: repos.value, axisLabel },
    visualMap: {
      min: 0, max: heatMax.value,
      orient: 'horizontal', left: 'center', bottom: 0, textStyle: { color },
    },
    series: [{
      type: 'heatmap',
      label: { show: repos.value.length <= maxLabeledRows },
      data: viewCells.value.map((c) => [blockers.value.indexOf(c.blocker), repos.value.indexOf(c.repo_full_name), c.active]),
    }],
  })
  heat?.on('click', (params) => {
    const point = params.data
    if (!Array.isArray(point)) return
    const blocker = blockers.value[Number(point[0])]
    const repo = repos.value[Number(point[1])]
    if (repo && blocker) emit('select-cell', repo, blocker)
  })
  draw(flowEl.value, {
    ...base, legend, grid,
    xAxis: { type: 'category', data: d.weekly_flow.map((w) => w.week_start.slice(0, 10)), axisLabel },
    yAxis: { type: 'value', minInterval: 1, axisLabel },
    series: [
      { name: 'Opened', type: 'line', symbol: 'circle', data: d.weekly_flow.map((w) => w.opened) },
      { name: 'Merged', type: 'line', symbol: 'triangle', data: d.weekly_flow.map((w) => w.merged) },
      { name: 'Closed unmerged', type: 'line', symbol: 'rect', data: d.weekly_flow.map((w) => w.closed_unmerged) },
    ],
  })

  observer = new ResizeObserver(() => charts.forEach((chart) => chart.resize()))
  observer.observe(root.value)
}

async function load(): Promise<void> {
  if (!props.expanded) return
  controller?.abort()
  const current = new AbortController()
  controller = current
  error.value = null
  try {
    const response = await api.getAnalytics(days.value, current.signal)
    if (current.signal.aborted) return
    data.value = response
    await render()
  } catch {
    if (!current.signal.aborted) error.value = 'Analytics refresh failed'
  }
}

watch(() => [props.expanded, props.revision] as const, () => {
  if (props.expanded) void load()
  else {
    generation += 1
    controller?.abort()
    disposeCharts()
  }
}, { immediate: true })
watch(() => props.expanded, async (expanded) => {
  if (!expanded) return
  await nextTick()
  if (props.expanded) root.value?.scrollIntoView?.({ block: 'start' })
}, { flush: 'post' })
watch(() => [table.value, props.theme, props.view] as const, () => { void render() }, { flush: 'post' })
watch(days, () => {
  disposeCharts()
  data.value = null
  void load()
})

onBeforeUnmount(() => {
  generation += 1
  controller?.abort()
  disposeCharts()
})
</script>

<template>
  <section ref="root" class="panel" aria-label="Analytics">
    <div class="head">
      <WlButton size="sm" :aria-expanded="expanded" @click="emit('update:expanded', !expanded)">
        {{ expanded ? '▾ Hide analytics' : '▸ Show analytics' }}
      </WlButton>
      <template v-if="expanded">
        <WlButton size="sm" :aria-pressed="table" @click="table = !table">{{ table ? 'Show chart view' : 'Show table view' }}</WlButton>
        <div class="window" role="group" aria-label="Analytics window">
          <WlButton v-for="option in DAY_OPTIONS" :key="option" size="sm" :aria-pressed="days === option" @click="days = option">{{ option }}d</WlButton>
        </div>
        <template v-if="data">
          <span v-if="!data.coverage_complete">! Partial coverage</span>
          <span>Data since {{ data.coverage_start.slice(0, 10) }}</span>
          <span>{{ data.open_total }} open across both views</span>
        </template>
      </template>
    </div>

    <template v-if="expanded">
      <p v-if="error" role="alert">✕ {{ error }}</p>
      <div v-if="!data && !error" aria-busy="true"><WlSkeleton height="100dvh" /></div>
      <div v-if="data" class="grid">
        <article>
          <h3>Aging queue</h3>
          <table v-if="table">
            <caption class="sr">Open pull requests by age</caption>
            <thead><tr><th scope="col">Age</th><th scope="col">Active</th><th scope="col">Waiting</th><th scope="col">Drafts</th></tr></thead>
            <tbody>
              <tr v-for="row in data.aging" :key="row.bucket">
                <th scope="row">{{ formatAgeBucket(row.bucket) }}</th><td>{{ row.active }}</td><td>{{ row.waiting }}</td><td>{{ row.drafts }}</td>
              </tr>
            </tbody>
          </table>
          <div v-else ref="agingEl" class="chart" role="img" aria-label="Stacked bars of pull requests by age" />
        </article>
        <article>
          <h3>Repository by blocker ({{ viewLabel }})</h3>
          <p class="muted">Open pull requests excluding snoozed ones.</p>
          <p v-if="!hasQueueCounts" class="muted">Queue counts unavailable.</p>
          <p v-else-if="!viewCells.length" class="muted">{{ data.coverage_complete ? 'No matching pull requests.' : 'No matches in the available data.' }}</p>
          <table v-else-if="table">
            <caption class="sr">Blocker counts per repository for {{ viewLabel }}</caption>
            <thead><tr><th scope="col">Repository</th><th scope="col">Blocker</th><th scope="col">Count</th></tr></thead>
            <tbody>
              <tr v-for="cell in viewCells" :key="`${cell.repo_full_name}:${cell.blocker}`">
                <th scope="row">{{ cell.repo_full_name }}</th>
                <td><button type="button" class="link-cell" :aria-label="`Filter ${cell.repo_full_name} by ${blockerMeta(cell.blocker).label}`" @click="emit('select-cell', cell.repo_full_name, cell.blocker)">{{ blockerMeta(cell.blocker).label }}</button></td>
                <td>{{ cell.active }}</td>
              </tr>
            </tbody>
          </table>
          <div
            v-else ref="heatEl" class="chart heat" role="img"
            :style="heatStyle"
            :aria-label="`Heatmap of blockers per repository for ${viewLabel}`"
          />
          <p v-if="!table && viewCells.length" class="muted">Select a cell to filter the list. The table view offers the same action by keyboard.</p>
        </article>
        <article>
          <h3>Weekly throughput</h3>
          <p class="muted">A pull request you both maintain and authored is counted once.</p>
          <table v-if="table">
            <caption class="sr">Weekly pull request flow</caption>
            <thead><tr><th scope="col">Week</th><th scope="col">Opened</th><th scope="col">Merged</th><th scope="col">Closed unmerged</th><th scope="col">Reopened</th><th scope="col">Backlog</th></tr></thead>
            <tbody>
              <tr v-for="week in data.weekly_flow" :key="week.week_start">
                <th scope="row">{{ week.week_start.slice(0, 10) }}</th><td>{{ week.opened }}</td><td>{{ week.merged }}</td><td>{{ week.closed_unmerged }}</td><td>{{ week.reopened }}</td><td>{{ week.backlog_end }}</td>
              </tr>
            </tbody>
          </table>
          <div v-else ref="flowEl" class="chart" role="img" aria-label="Lines of weekly opened, merged and closed pull requests" />
        </article>
        <article>
          <h3>Time to first review</h3>
          <dl>
            <dt>p50</dt><dd>{{ data.first_review.p50_hours === null ? 'Not enough data' : `${data.first_review.p50_hours.toFixed(1)}h` }}</dd>
            <dt>p90</dt><dd>{{ data.first_review.p90_hours === null ? 'Not enough data' : `${data.first_review.p90_hours.toFixed(1)}h` }}</dd>
            <dt>Sample size</dt><dd>{{ data.first_review.sample_size }}</dd>
            <dt>Open without review</dt><dd>{{ data.first_review.open_without_review }}</dd>
            <dt>Measured from creation</dt><dd>{{ data.first_review.from_created_fallback }}</dd>
            <dt>Window</dt><dd>{{ data.days }} days</dd>
          </dl>
        </article>
        <article v-if="data.merge_latency">
          <h3>Time to merge</h3>
          <p class="muted">Unmerged pull requests are excluded.</p>
          <dl>
            <dt>p50</dt><dd>{{ data.merge_latency.p50_hours === null ? 'Not enough data' : `${data.merge_latency.p50_hours.toFixed(1)}h` }}</dd>
            <dt>p90</dt><dd>{{ data.merge_latency.p90_hours === null ? 'Not enough data' : `${data.merge_latency.p90_hours.toFixed(1)}h` }}</dd>
            <dt>Sample size</dt><dd>{{ data.merge_latency.sample_size }}</dd>
            <dt>Window</dt><dd>{{ data.days }} days</dd>
          </dl>
        </article>
      </div>
    </template>
  </section>
</template>

<style scoped>
.panel { padding: 8px 16px; }
.head { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; font-size: 13px; }
.grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(360px, 100%), 1fr)); gap: 12px; margin-top: 8px; }
article { min-width: 0; overflow-x: auto; border: 1px solid color-mix(in srgb, currentColor 18%, transparent); border-radius: 8px; padding: 10px; }
h3 { margin: 0 0 6px; font-size: 14px; }
.chart { height: 260px; width: 100%; }
.heat { min-height: calc(2 * var(--wl-space-64) + var(--rows) * var(--wl-space-24)); }
table { width: 100%; border-collapse: collapse; font-size: 13px; }
th, td { text-align: left; padding: 4px 6px; border-bottom: 1px solid color-mix(in srgb, currentColor 14%, transparent); }
dl { display: grid; grid-template-columns: auto 1fr; gap: 6px 16px; }
dd { margin: 0; }
.window { display: flex; gap: 4px; }
.link-cell { background: none; border: 0; padding: 0; color: inherit; font: inherit; text-align: left; text-decoration: underline; cursor: pointer; }
.muted { opacity: 0.72; font-size: 12px; }
.sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
