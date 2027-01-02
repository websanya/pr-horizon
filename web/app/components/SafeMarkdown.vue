<script setup lang="ts">
import { computed, defineComponent, h, Fragment, type PropType, type VNodeChild } from 'vue'
import { safeExternalUrl } from '../composables/useFormat'
import { parseSafeMarkdownDoc, type InlineToken, type ListBlock, type ListItem } from '../utils/safeMarkdown'

const props = defineProps<{
  source: string | null | undefined
  compact?: boolean
  externalUrl?: string | null
}>()

const doc = computed(() => parseSafeMarkdownDoc(props.source))
const safeHref = computed(() => safeExternalUrl(props.externalUrl))

function renderChildren(tokens: InlineToken[]): VNodeChild[] {
  return tokens.map((token, index) => renderToken(token, index))
}

function renderToken(token: InlineToken, index: number): VNodeChild {
  switch (token.kind) {
    case 'text':
      return token.text
    case 'code':
      return h('code', { key: index, class: 'md-code' }, token.text)
    case 'strong':
      return h('strong', { key: index }, renderChildren(token.children))
    case 'em':
      return h('em', { key: index }, renderChildren(token.children))
    case 'link': {
      const content =
        token.children && token.children.length > 0 ? renderChildren(token.children) : token.label
      return h('a', { key: index, href: token.href, target: '_blank', rel: 'noopener noreferrer' }, content)
    }
    case 'br':
      return h('br', { key: index })
  }
}

function renderListItem(item: ListItem, index: number): VNodeChild {
  const children: VNodeChild[] = []
  if (item.checked !== null) {
    children.push(
      h('span', { class: 'md-task' }, [
        h('span', { 'aria-hidden': 'true' }, item.checked ? '☑ ' : '☐ '),
        h('span', { class: 'md-sr' }, item.checked ? 'done: ' : 'open: '),
      ]),
    )
  }
  children.push(h(SafeInline, { tokens: item.tokens }))
  const sublists = item.children
  if (sublists !== undefined) {
    for (let k = 0; k < sublists.length; k++) {
      children.push(h(SafeList, { list: sublists[k]! }))
    }
  }
  return h('li', { key: index, class: item.checked !== null ? 'md-task-item' : undefined }, children)
}

const SafeInline = defineComponent({
  name: 'SafeInline',
  props: { tokens: { type: Array as PropType<InlineToken[]>, required: true } },
  setup(componentProps) {
    return () => h(Fragment, null, renderChildren(componentProps.tokens))
  },
})

const SafeList = defineComponent({
  name: 'SafeList',
  props: { list: { type: Object as PropType<ListBlock>, required: true } },
  setup(componentProps) {
    return () => {
      const list = componentProps.list
      const attrs: Record<string, unknown> = {
        class: list.ordered ? 'md-list md-ol' : 'md-list md-ul',
      }
      if (list.ordered) attrs.start = list.start
      return h(list.ordered ? 'ol' : 'ul', attrs, list.items.map((item, index) => renderListItem(item, index)))
    }
  },
})
</script>

<template>
  <div class="safe-md" :class="{ compact }">
    <template v-for="(block, blockIndex) in doc.blocks" :key="blockIndex">
      <p v-if="block.kind === 'heading'" class="md-h" :class="'md-h-' + block.level">
        <strong><SafeInline :tokens="block.tokens" /></strong>
      </p>
      <p v-else-if="block.kind === 'paragraph'" class="md-p">
        <SafeInline :tokens="block.tokens" />
      </p>
      <pre v-else-if="block.kind === 'code'" class="md-pre"><code>{{ block.text }}</code></pre>
      <SafeList v-else-if="block.kind === 'list'" :list="block" />
      <blockquote v-else-if="block.kind === 'blockquote'" class="md-quote">
        <SafeInline :tokens="block.tokens" />
      </blockquote>
      <hr v-else-if="block.kind === 'hr'" class="md-hr">
    </template>
    <p v-if="doc.truncated" class="md-truncated">
      Content truncated.
      <a v-if="safeHref" :href="safeHref" target="_blank" rel="noopener noreferrer">Read full text on GitHub</a>
    </p>
  </div>
</template>

<style scoped>
.safe-md {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 8px;
  font-size: 13px;
  line-height: 1.5;
  overflow-wrap: anywhere;
  color: inherit;
}
.safe-md.compact {
  gap: 4px;
  font-size: 12px;
}
.md-h {
  margin: 0;
  font-weight: 650;
}
.md-h-1 { font-size: 1.3em; }
.md-h-2 { font-size: 1.18em; }
.md-h-3 { font-size: 1.08em; }
.md-h-4 { font-size: 1em; }
.md-h-5, .md-h-6 { font-size: 0.95em; }
.md-p { margin: 0; }
.md-pre {
  margin: 0;
  padding: 8px 10px;
  font-family: var(--font-mono);
  background: var(--wl-bg-soft);
  border: 1px solid var(--prh-border);
  border-radius: 6px;
  overflow-x: auto;
  font-size: 0.92em;
  line-height: 1.45;
}
.md-quote {
  margin: 0;
  padding: 2px 10px;
  border-left: 3px solid var(--prh-border);
}
.md-hr {
  border: 0;
  border-top: 1px solid var(--prh-border);
  margin: 4px 0;
}
.safe-md :deep(.md-list) {
  margin: 0;
  padding-left: 22px;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.safe-md :deep(.md-ul) { list-style-type: disc; }
.safe-md :deep(.md-ol) { list-style-type: decimal; }
.safe-md :deep(.md-list > li.md-task-item) { list-style-type: none; }
.safe-md :deep(.md-task) { white-space: nowrap; }
.md-truncated {
  margin: 0;
  font-size: 0.92em;
  color: var(--prh-muted);
}
.safe-md :deep(.md-sr) {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
  white-space: nowrap;
}
.safe-md :deep(.md-code) {
  font-family: var(--font-mono);
  background: var(--wl-bg-soft);
  border-radius: 4px;
  padding: 0 4px;
  font-size: 0.92em;
}
.safe-md :deep(strong) { font-weight: 650; }
.safe-md :deep(em) { font-style: italic; }
.safe-md :deep(a) {
  color: inherit;
  text-decoration: underline;
  text-underline-offset: 2px;
  text-decoration-color: var(--prh-incoming, currentColor);
}
.safe-md :deep(a:focus-visible) {
  text-decoration-color: var(--prh-outgoing, currentColor);
}
</style>
