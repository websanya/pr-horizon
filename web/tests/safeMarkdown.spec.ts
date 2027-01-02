// @vitest-environment happy-dom
import { describe, it, expect } from 'vitest'
import { mount } from '@vue/test-utils'
import SafeMarkdown from '../app/components/SafeMarkdown.vue'
import {
  parseSafeMarkdown,
  parseSafeMarkdownDoc,
  MAX_MARKDOWN_CHARS,
  MAX_BLOCKS,
  MAX_LIST_ITEMS,
  MAX_INLINE_TOKENS,
  type BlockNode,
  type InlineToken,
  type ListBlock,
  type ListItem,
} from '../app/utils/safeMarkdown'

function countInlineTokens(tokens: InlineToken[]): number {
  return tokens.reduce(
    (total, token) =>
      total + 1 + ('children' in token && token.children ? countInlineTokens(token.children) : 0),
    0,
  )
}

function collectText(tokens: InlineToken[]): string {
  return tokens
    .map((token) => {
      if ('text' in token) return token.text
      if ('children' in token && token.children) return collectText(token.children)
      if ('label' in token) return token.label
      return ''
    })
    .join('')
}

function countListItems(items: ListItem[]): number {
  return items.reduce(
    (total, item) =>
      total
      + 1
      + (item.children
        ? item.children.reduce((sum, list) => sum + countListItems(list.items), 0)
        : 0),
    0,
  )
}

function firstSublist(list: ListBlock): ListBlock | undefined {
  for (const item of list.items) {
    const children = item.children
    if (children !== undefined && children.length > 0) return children[0]
  }
  return undefined
}

function listDepth(list: ListBlock): number {
  let depth = 1
  let cur: ListBlock = list
  for (;;) {
    const child = firstSublist(cur)
    if (child === undefined) break
    cur = child
    depth++
  }
  return depth
}

function deepestList(list: ListBlock): ListBlock {
  let cur: ListBlock = list
  for (;;) {
    const child = firstSublist(cur)
    if (child === undefined) break
    cur = child
  }
  return cur
}

function expectOnlySafeLinks(wrapper: ReturnType<typeof mount>): void {
  for (const anchor of wrapper.findAll('a')) {
    const href = anchor.attributes('href') ?? ''
    expect(href).toMatch(/^https?:\/\//)
    expect(href).not.toContain('user:pass')
    expect(href).not.toContain('javascript:')
    expect(href).not.toContain('data:')
  }
}

describe('parseSafeMarkdown nullish input', () => {
  it('returns [] for null', () => {
    expect(parseSafeMarkdown(null)).toEqual([])
  })

  it('returns [] for undefined', () => {
    expect(parseSafeMarkdown(undefined)).toEqual([])
  })

  it('returns [] for empty string', () => {
    expect(parseSafeMarkdown('')).toEqual([])
  })
})

describe('parseSafeMarkdown + SafeMarkdown headings', () => {
  it('parses #..###### as heading blocks with levels 1..6', () => {
    const blocks = parseSafeMarkdown('# one\n\n## two\n\n### three\n\n#### four\n\n##### five\n\n###### six')
    expect(blocks).toHaveLength(6)
    expect(blocks.map((b) => b.kind)).toEqual(Array(6).fill('heading'))
    expect(blocks.map((b) => (b.kind === 'heading' ? b.level : 0))).toEqual([1, 2, 3, 4, 5, 6])
  })

  it('renders headings as <p class="md-h"> with <strong>, never as h1..h6', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '# Title\n\n### Small title' },
    })
    const headings = wrapper.findAll('p.md-h')
    expect(headings).toHaveLength(2)
    expect(headings[0]!.find('strong').exists()).toBe(true)
    expect(headings[0]!.text()).toContain('Title')
    expect(headings[0]!.classes()).toContain('md-h-1')
    expect(headings[1]!.classes()).toContain('md-h-3')
    expect(wrapper.element.querySelectorAll('h1, h2, h3, h4, h5, h6')).toHaveLength(0)
  })
})

describe('parseSafeMarkdown + SafeMarkdown blocks', () => {
  it('preserves single line breaks inside a paragraph as <br>', () => {
    const blocks = parseSafeMarkdown('alpha\nbeta')
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('paragraph')
    const kinds = blocks[0]!.kind === 'paragraph' ? blocks[0]!.tokens.map((t) => t.kind) : []
    expect(kinds).toContain('br')

    const wrapper = mount(SafeMarkdown, { props: { source: 'alpha\nbeta' } })
    const paragraph = wrapper.find('p.md-p')
    expect(paragraph.exists()).toBe(true)
    expect(paragraph.element.querySelectorAll('br')).toHaveLength(1)
    expect(paragraph.text()).toContain('alpha')
    expect(paragraph.text()).toContain('beta')
  })

  it('renders --- and *** as <hr class="md-hr">', () => {
    const dash = parseSafeMarkdown('---')
    expect(dash).toHaveLength(1)
    expect(dash[0]!.kind).toBe('hr')

    const star = parseSafeMarkdown('***')
    expect(star).toHaveLength(1)
    expect(star[0]!.kind).toBe('hr')

    const wrapper = mount(SafeMarkdown, { props: { source: '---\n\n***' } })
    expect(wrapper.findAll('hr.md-hr')).toHaveLength(2)
  })

  it('renders blockquotes with joined lines and <br> separators', () => {
    const blocks = parseSafeMarkdown('> first\n> second')
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('blockquote')

    const wrapper = mount(SafeMarkdown, { props: { source: '> first\n> second' } })
    const quote = wrapper.find('blockquote.md-quote')
    expect(quote.exists()).toBe(true)
    expect(quote.text()).toContain('first')
    expect(quote.text()).toContain('second')
    expect(quote.element.querySelectorAll('br')).toHaveLength(1)
  })

  it('renders unordered lists with -, * and + markers', () => {
    const blocks = parseSafeMarkdown('- a\n- b\n\n* c\n* d\n\n+ e\n+ f')
    const lists = blocks.filter((b) => b.kind === 'list')
    expect(lists).toHaveLength(3)
    for (const list of lists) {
      expect(list.kind === 'list' && list.ordered).toBe(false)
      expect(list.kind === 'list' && list.items).toHaveLength(2)
    }

    const wrapper = mount(SafeMarkdown, { props: { source: '- a\n- b' } })
    const list = wrapper.find('ul.md-list.md-ul')
    expect(list.exists()).toBe(true)
    expect(list.findAll('li')).toHaveLength(2)
  })

  it('renders ordered lists as <ol> with explicit start numbers', () => {
    const blocks = parseSafeMarkdown('1. one\n2. two')
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('list')
    expect(blocks[0]!.kind === 'list' && blocks[0]!.ordered).toBe(true)
    expect(blocks[0]!.kind === 'list' && blocks[0]!.start).toBe(1)
    expect(blocks[0]!.kind === 'list' && blocks[0]!.items).toHaveLength(2)

    const split = parseSafeMarkdown('5. fifth\n6. sixth')
    expect(split).toHaveLength(1)
    expect(split[0]!.kind === 'list' && split[0]!.start).toBe(5)

    const wrapper = mount(SafeMarkdown, { props: { source: '5. fifth\n6. sixth' } })
    const list = wrapper.find('ol.md-list.md-ol')
    expect(list.exists()).toBe(true)
    expect(list.attributes('start')).toBe('5')
    expect(list.findAll('li')).toHaveLength(2)
  })

  it('parses task list checked state', () => {
    const blocks = parseSafeMarkdown('- [ ] milk\n- [x] bread\n- plain')
    expect(blocks).toHaveLength(1)
    const list = blocks[0]
    expect(list!.kind).toBe('list')
    if (list!.kind !== 'list') return
    expect(list!.items).toHaveLength(3)
    expect(list!.items[0]!.checked).toBe(false)
    expect(list!.items[1]!.checked).toBe(true)
    expect(list!.items[2]!.checked).toBeNull()
  })

  it('renders task items with screen-reader prefixes open: and done:', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '- [ ] milk\n- [x] bread' },
    })
    const tasks = wrapper.findAll('.md-task')
    expect(tasks).toHaveLength(2)
    expect(wrapper.findAll('li.md-task-item')).toHaveLength(2)
    const srTexts = wrapper.findAll('.md-sr').map((el) => el.text())
    expect(srTexts[0]).toBe('open:')
    expect(srTexts[1]).toBe('done:')
    expect(wrapper.text()).toContain('milk')
    expect(wrapper.text()).toContain('bread')
  })
})

describe('parseSafeMarkdown nested lists', () => {
  it('nests sublists indented 2 and 4 spaces inside an active list', () => {
    const two = parseSafeMarkdown('- parent\n  - child')
    expect(two).toHaveLength(1)
    const twoList = two[0]!
    if (twoList.kind !== 'list') throw new Error('expected list')
    expect(twoList.items).toHaveLength(1)
    expect(twoList.items[0]!.children).toHaveLength(1)
    expect(twoList.items[0]!.children![0]!.ordered).toBe(false)
    expect(twoList.items[0]!.children![0]!.items).toHaveLength(1)

    const four = parseSafeMarkdown('- parent\n    - child')
    const fourList = four[0]!
    if (fourList.kind !== 'list') throw new Error('expected list')
    expect(fourList.items[0]!.children).toHaveLength(1)
    expect(fourList.items[0]!.children![0]!.items).toHaveLength(1)
  })

  it('nests ordered sublists and preserves start numbers', () => {
    const blocks = parseSafeMarkdown('1. parent\n  3. child')
    const root = blocks[0]!
    if (root.kind !== 'list') throw new Error('expected list')
    const child = root.items[0]!.children![0]!
    expect(child.ordered).toBe(true)
    expect(child.start).toBe(3)
    expect(child.items).toHaveLength(1)
  })

  it('nests task lists inside sublists', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '- parent\n  - [x] done\n  - [ ] open' },
    })
    expect(wrapper.findAll('li.md-task-item')).toHaveLength(2)
    expect(wrapper.findAll('.md-task')).toHaveLength(2)
    const srTexts = wrapper.findAll('.md-sr').map((el) => el.text())
    expect(srTexts).toEqual(['done:', 'open:'])
  })

  it('switches ul <-> ol at a nested indent, attaching a second sublist', () => {
    const blocks = parseSafeMarkdown('1. parent\n   - a\n   2. b')
    const root = blocks[0]!
    if (root.kind !== 'list') throw new Error('expected list')
    expect(root.items).toHaveLength(1)
    const children = root.items[0]!.children
    expect(children).toHaveLength(2)
    expect(children![0]!.ordered).toBe(false)
    expect(children![0]!.items).toHaveLength(1)
    expect(children![1]!.ordered).toBe(true)
    expect(children![1]!.start).toBe(2)

    expect(children![1]!.items).toHaveLength(1)
  })

  it('switches ol <-> ul at a nested indent as well', () => {
    const blocks = parseSafeMarkdown('- parent\n   1. a\n   - b')
    const root = blocks[0]!
    if (root.kind !== 'list') throw new Error('expected list')
    const children = root.items[0]!.children
    expect(children).toHaveLength(2)
    expect(children![0]!.ordered).toBe(true)
    expect(children![1]!.ordered).toBe(false)
  })

  it('keeps a top-level 4-space-indented list line as a paragraph', () => {
    const blocks = parseSafeMarkdown('    - item')
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('paragraph')
  })

  it('treats 1-space-misaligned markers as sibling items at the current level', () => {
    const one = parseSafeMarkdown('- a\n - b')
    expect(one).toHaveLength(1)
    const oneList = one[0]!
    if (oneList.kind !== 'list') throw new Error('expected list')
    expect(oneList.items).toHaveLength(2)
    expect(oneList.items.map((item) => collectText(item.tokens))).toEqual(['a', 'b'])

    const deep = parseSafeMarkdown('- a\n    - b\n     - c')
    expect(deep).toHaveLength(1)
    const deepList = deep[0]!
    if (deepList.kind !== 'list') throw new Error('expected list')
    expect(deepList.items).toHaveLength(1)
    const nested = deepList.items[0]!.children
    expect(nested).toHaveLength(1)
    expect(nested![0]!.items).toHaveLength(2)
    expect(collectText(nested![0]!.items[0]!.tokens)).toBe('b')
    expect(collectText(nested![0]!.items[1]!.tokens)).toBe('c')
  })

  it('renders nested lists through SafeMarkdown', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '1. parent\n  - child\n    1. grandchild' },
    })
    expect(wrapper.find('ol.md-list > li > ul.md-list > li > ol.md-list').exists()).toBe(true)
    expect(wrapper.text()).toContain('grandchild')
  })

  it('clamps nesting deeper than MAX_LIST_DEPTH at depth 4', () => {
    const blocks = parseSafeMarkdown('- l1\n  - l2\n    - l3\n      - l4\n        - l5\n          - l6')
    const root = blocks[0]!
    if (root.kind !== 'list') throw new Error('expected list')
    expect(listDepth(root)).toBe(4)
    const deepest = deepestList(root)
    expect(deepest.items.map((item) => collectText(item.tokens))).toEqual(['l4', 'l5', 'l6'])
  })

  it('caps nested items at MAX_LIST_ITEMS and still renders following top-level blocks', () => {
    const nested = [
      '- root',
      ...Array.from({ length: MAX_LIST_ITEMS + 5 }, (_, i) => `  - item ${i}`),
    ].join('\n')
    const doc = parseSafeMarkdownDoc([nested, 'after paragraph'].join('\n\n'))
    expect(doc.truncated).toBe(true)
    expect(doc.blocks.map((b) => b.kind)).toEqual(['list', 'paragraph'])
    const [first, paragraph] = doc.blocks
    if (first?.kind !== 'list') throw new Error('expected list')
    expect(countListItems(first.items)).toBe(MAX_LIST_ITEMS)
    expect(paragraph?.kind === 'paragraph' && collectText(paragraph.tokens)).toBe('after paragraph')
  })
})

describe('parseSafeMarkdown fenced code blocks', () => {
  it('preserves fenced content literally (backticks + language tag)', () => {
    const source = ['```ts', "const a = '<script>alert(1)</script>'", '**not bold**', '```'].join('\n')
    const blocks = parseSafeMarkdown(source)
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('code')
    if (blocks[0]!.kind !== 'code') return
    expect(blocks[0]!.lang).toBe('ts')
    expect(blocks[0]!.text).toContain('<script>alert(1)</script>')
    expect(blocks[0]!.text).toContain('**not bold**')
    expect(blocks[0]!.text).not.toContain('```')
  })

  it('preserves tilde fences literally', () => {
    const source = ['~~~', '<img src=x onerror=alert(1)>', '~~~'].join('\n')
    const blocks = parseSafeMarkdown(source)
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('code')
    if (blocks[0]!.kind !== 'code') return
    expect(blocks[0]!.text).toBe('<img src=x onerror=alert(1)>')
  })

  it('handles unclosed fences cleanly', () => {
    const blocks = parseSafeMarkdown('```\nunclosed **text**\nmore')
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('code')
    if (blocks[0]!.kind !== 'code') return
    expect(blocks[0]!.text).toBe('unclosed **text**\nmore')
  })

  it('renders code fences inside <pre><code> without interpreting markup', () => {
    const source = ['```', '<script>alert(1)</script>', '**not bold**', '```'].join('\n')
    const wrapper = mount(SafeMarkdown, { props: { source } })
    const pre = wrapper.find('pre.md-pre code')
    expect(pre.exists()).toBe(true)
    expect(pre.text()).toContain('<script>alert(1)</script>')
    expect(pre.text()).toContain('**not bold**')
    expect(pre.element.querySelectorAll('em, strong')).toHaveLength(0)
    expect(wrapper.element.querySelectorAll('script')).toHaveLength(0)
    expect(wrapper.html()).not.toContain('<script')
  })
})

describe('parseSafeMarkdown + SafeMarkdown inline formatting and links', () => {
  it('renders inline code literally', () => {
    const blocks = parseSafeMarkdown('use `npm run dev` now')
    expect(blocks[0]!.kind).toBe('paragraph')
    if (blocks[0]!.kind !== 'paragraph') return
    const code = blocks[0]!.tokens.find((t) => t.kind === 'code')
    expect(code).toBeDefined()
    expect(code && 'text' in code && code.text).toBe('npm run dev')

    const wrapper = mount(SafeMarkdown, { props: { source: 'use `npm run dev` now' } })
    const codeEl = wrapper.find('code.md-code')
    expect(codeEl.exists()).toBe(true)
    expect(codeEl.text()).toBe('npm run dev')
  })

  it('renders **bold** as <strong>', () => {
    const blocks = parseSafeMarkdown('**bold text**')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    expect(blocks[0]!.tokens.some((t) => t.kind === 'strong')).toBe(true)

    const wrapper = mount(SafeMarkdown, { props: { source: '**bold text**' } })
    expect(wrapper.find('strong').exists()).toBe(true)
    expect(wrapper.find('strong').text()).toBe('bold text')
  })

  it('renders *em* and _em_ as <em>', () => {
    const star = parseSafeMarkdown('*italic*')
    if (star[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    expect(star[0]!.tokens.some((t) => t.kind === 'em')).toBe(true)

    const underscore = parseSafeMarkdown('_italic_')
    if (underscore[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    expect(underscore[0]!.tokens.some((t) => t.kind === 'em')).toBe(true)

    const wrapper = mount(SafeMarkdown, { props: { source: '*a* and _b_' } })
    expect(wrapper.findAll('em')).toHaveLength(2)
  })

  it('keeps snake_case_names, Unicode identifiers and __dunders__ as plain text', () => {
    for (const source of ['snake_case_names', 'имя_поля_таблицы', '__dunder__', 'some __dunders__ here']) {
      const blocks = parseSafeMarkdown(source)
      expect(blocks[0]!.kind).toBe('paragraph')
      if (blocks[0]!.kind !== 'paragraph') continue
      expect(blocks[0]!.tokens.every((t) => t.kind === 'text')).toBe(true)
    }

    const wrapper = mount(SafeMarkdown, { props: { source: 'snake_case_names __dunders__' } })
    expect(wrapper.find('em').exists()).toBe(false)
    expect(wrapper.find('strong').exists()).toBe(false)
    expect(wrapper.text()).toContain('snake_case_names')
    expect(wrapper.text()).toContain('__dunders__')
  })

  it('renders valid https links with target=_blank and rel=noopener noreferrer', () => {
    const blocks = parseSafeMarkdown('[docs](https://example.com/page)')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    const link = blocks[0]!.tokens.find((t) => t.kind === 'link')
    expect(link).toBeDefined()
    expect(link && 'href' in link && link.href).toContain('example.com')

    const wrapper = mount(SafeMarkdown, {
      props: { source: '[docs](https://example.com/page)' },
    })
    const anchor = wrapper.find('a')
    expect(anchor.exists()).toBe(true)
    expect(anchor.attributes('href')).toContain('example.com')
    expect(anchor.attributes('target')).toBe('_blank')
    expect(anchor.attributes('rel')).toBe('noopener noreferrer')
    expect(anchor.text()).toBe('docs')
  })

  it('renders badge links and URLs with balanced parentheses', () => {
    const badge = mount(SafeMarkdown, {
      props: { source: '[![CI](https://example.com/badge.svg)](https://example.com/actions)' },
    })
    expect(badge.element.querySelectorAll('img')).toHaveLength(0)
    const badgeAnchor = badge.find('a')
    expect(badgeAnchor.exists()).toBe(true)
    expect(badgeAnchor.attributes('href')).toBe('https://example.com/actions')
    expect(badgeAnchor.text()).toBe('[Image: CI]')

    const wiki = mount(SafeMarkdown, {
      props: { source: '[Rust](https://en.wikipedia.org/wiki/Rust_(programming_language))' },
    })
    const wikiAnchor = wiki.find('a')
    expect(wikiAnchor.exists()).toBe(true)
    expect(wikiAnchor.attributes('href')).toBe('https://en.wikipedia.org/wiki/Rust_(programming_language)')
    expect(wikiAnchor.text()).toBe('Rust')
  })

  it('renders inline code, strong and em inside link labels', () => {
    const blocks = parseSafeMarkdown('[`paint_quote`](https://example.com)')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    const link = blocks[0]!.tokens.find((t) => t.kind === 'link')
    expect(link).toBeDefined()
    expect(link?.kind === 'link' && link.children?.[0]?.kind).toBe('code')

    const wrapper = mount(SafeMarkdown, {
      props: { source: '[`paint_quote`](https://example.com)' },
    })
    const anchor = wrapper.find('a')
    expect(anchor.exists()).toBe(true)
    expect(anchor.attributes('href')).toBe('https://example.com/')
    const code = anchor.find('code.md-code')
    expect(code.exists()).toBe(true)
    expect(code.text()).toBe('paint_quote')

    const rich = mount(SafeMarkdown, {
      props: { source: '[**bold** and *em*](https://example.com)' },
    })
    expect(rich.find('a strong').text()).toBe('bold')
    expect(rich.find('a em').text()).toBe('em')
  })

  it('never nests <a> inside <a>; badge links stay a single anchor', () => {
    const nested = mount(SafeMarkdown, {
      props: { source: '[outer [inner](https://b.example)](https://a.example)' },
    })
    expect(nested.element.querySelectorAll('a')).toHaveLength(1)
    const nestedAnchor = nested.find('a')
    expect(nestedAnchor.attributes('href')).toBe('https://a.example/')
    expect(nestedAnchor.text()).toBe('outer inner')

    const badge = mount(SafeMarkdown, {
      props: { source: '[![CI](https://example.com/badge.svg)](https://example.com/actions)' },
    })
    expect(badge.element.querySelectorAll('a')).toHaveLength(1)
    expect(badge.find('a').attributes('href')).toBe('https://example.com/actions')
    expect(badge.find('a').text()).toBe('[Image: CI]')
    expect(badge.element.querySelectorAll('img')).toHaveLength(0)
  })

  it('renders a safe inner link inside an unsafe outer link', () => {
    const blocks = parseSafeMarkdown('[see [docs](https://ok.example)](javascript:x)')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    const links = blocks[0]!.tokens.filter((t) => t.kind === 'link')

    expect(links).toHaveLength(1)
    const link = links[0]
    expect(link && 'href' in link && link.href).toBe('https://ok.example/')

    const wrapper = mount(SafeMarkdown, {
      props: { source: '[see [docs](https://ok.example)](javascript:x)' },
    })
    const anchors = wrapper.findAll('a')
    expect(anchors).toHaveLength(1)
    expect(anchors[0]!.attributes('href')).toBe('https://ok.example/')
    expect(anchors[0]!.text()).toBe('docs')
    expect(anchors[0]!.findAll('a')).toHaveLength(0)
    expectOnlySafeLinks(wrapper)
  })

  it('strips optional link titles and never sets a title attribute', () => {
    const cases: Array<[string, string]> = [
      ['[t](https://example.com "title")', 'https://example.com/'],
      ["[t](https://example.com 'title')", 'https://example.com/'],
      ['[t](<https://example.com> "title")', 'https://example.com/'],
      ['[t](https://example.com "a \\"quoted\\" title")', 'https://example.com/'],
    ]
    for (const [source, href] of cases) {
      const wrapper = mount(SafeMarkdown, { props: { source } })
      const anchors = wrapper.findAll('a')
      expect(anchors).toHaveLength(1)
      expect(anchors[0]!.attributes('href')).toBe(href)
      expect(anchors[0]!.attributes('title')).toBeUndefined()
      expect(anchors[0]!.text()).toBe('t')
    }
  })

  it('neutralizes an unsafe URL even with a title', () => {
    const blocks = parseSafeMarkdown('[x](javascript:alert(1) "t")')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    expect(blocks[0]!.tokens.every((t) => t.kind !== 'link')).toBe(true)

    const wrapper = mount(SafeMarkdown, { props: { source: '[x](javascript:alert(1) "t")' } })
    expect(wrapper.findAll('a')).toHaveLength(0)
    expect(wrapper.text()).toBe('x')
  })

  it('keeps a link with invalid unquoted whitespace literal', () => {
    const blocks = parseSafeMarkdown('[a](https://a.example extra)')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    expect(blocks[0]!.tokens.every((t) => t.kind !== 'link')).toBe(true)
    expect(collectText(blocks[0]!.tokens)).toBe('[a](https://a.example extra)')

    const wrapper = mount(SafeMarkdown, { props: { source: '[a](https://a.example extra)' } })
    expect(wrapper.findAll('a')).toHaveLength(0)
    expect(wrapper.text()).toBe('[a](https://a.example extra)')
  })

  it('nests strong and emphasis cleanly', () => {
    const both = mount(SafeMarkdown, { props: { source: '***both***' } })
    expect(both.find('strong em').exists()).toBe(true)
    expect(both.find('strong em').text()).toBe('both')

    const mixed = mount(SafeMarkdown, { props: { source: '*italic with **bold** inside*' } })
    expect(mixed.find('em strong').exists()).toBe(true)
    expect(mixed.find('em strong').text()).toBe('bold')
    expect(mixed.find('em').text()).toBe('italic with bold inside')
  })

  it('renders *em **bold***, **bold *em*** and ***both*** with exact nesting', () => {
    const emBold = mount(SafeMarkdown, { props: { source: '*em **bold***' } })
    expect(emBold.element.querySelectorAll('em')).toHaveLength(1)
    expect(emBold.element.querySelectorAll('strong')).toHaveLength(1)
    expect(emBold.find('em strong').exists()).toBe(true)
    expect(emBold.find('em strong').text()).toBe('bold')
    expect(emBold.find('em').text()).toBe('em bold')

    const boldEm = mount(SafeMarkdown, { props: { source: '**bold *em***' } })
    expect(boldEm.element.querySelectorAll('em')).toHaveLength(1)
    expect(boldEm.element.querySelectorAll('strong')).toHaveLength(1)
    expect(boldEm.find('strong em').exists()).toBe(true)
    expect(boldEm.find('strong em').text()).toBe('em')
    expect(boldEm.find('strong').text()).toBe('bold em')

    const both = mount(SafeMarkdown, { props: { source: '***both***' } })
    expect(both.find('strong em').exists()).toBe(true)
    expect(both.find('strong em').text()).toBe('both')
    expect(both.element.textContent).toBe('both')
  })

  it('keeps intraword star runs literal without empty strong or em', () => {
    for (const source of ['a****b', 'ghp_****', 'x********']) {
      const blocks = parseSafeMarkdown(source)
      expect(blocks[0]!.kind).toBe('paragraph')
      if (blocks[0]!.kind !== 'paragraph') continue
      expect(collectText(blocks[0]!.tokens)).toBe(source)
      for (const token of blocks[0]!.tokens) {
        if ('children' in token && token.children) {
          expect(token.children.length).toBeGreaterThan(0)
        }
      }

      const wrapper = mount(SafeMarkdown, { props: { source } })
      expect(wrapper.text()).toBe(source)
    }

    const strongEm = mount(SafeMarkdown, { props: { source: '***x***' } })
    expect(strongEm.find('strong em').exists()).toBe(true)
    expect(strongEm.find('strong em').text()).toBe('x')
  })
})

describe('parseSafeMarkdown + SafeMarkdown security abuse cases', () => {
  it('renders raw <script> as escaped text, zero script elements', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '<script>alert(1)</script>' },
    })
    expect(wrapper.element.querySelectorAll('script')).toHaveLength(0)
    expect(wrapper.html()).not.toMatch(/<script/i)
    expect(wrapper.html()).toContain('&lt;script')
    expect(wrapper.text()).toContain('<script>alert(1)</script>')
  })

  it('renders <img src=x onerror=alert(1)> as text, zero img elements', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '<img src=x onerror=alert(1)>' },
    })
    expect(wrapper.element.querySelectorAll('img')).toHaveLength(0)
    expect(wrapper.element.querySelectorAll('[onerror]')).toHaveLength(0)
    expect(wrapper.html()).not.toMatch(/<img/i)
    expect(wrapper.html()).toContain('&lt;img')
    expect(wrapper.text()).toContain('<img src=x onerror=alert(1)>')
  })

  it('renders <iframe> as text, zero iframe elements', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: 'before <iframe src="//evil"></iframe> after' },
    })
    expect(wrapper.element.querySelectorAll('iframe')).toHaveLength(0)
    expect(wrapper.html()).not.toMatch(/<iframe/i)
    expect(wrapper.text()).toContain('<iframe')
  })

  it('neutralizes javascript: link URLs to plain text', () => {
    const blocks = parseSafeMarkdown('[xss](javascript:alert(1))')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    expect(blocks[0]!.tokens.every((t) => t.kind !== 'link')).toBe(true)

    const wrapper = mount(SafeMarkdown, { props: { source: '[xss](javascript:alert(1))' } })
    expect(wrapper.findAll('a')).toHaveLength(0)
    expect(wrapper.text()).toContain('xss')
  })

  it('neutralizes data: link URLs to plain text', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '[xss](data:text/html,hi)' },
    })
    expect(wrapper.findAll('a')).toHaveLength(0)
    expect(wrapper.text()).toContain('xss')
  })

  it('never leaks userinfo credentials into rendered links', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: '[cred](https://user:pass@example.com/)' },
    })
    expect(wrapper.findAll('a')).toHaveLength(0)
    expect(wrapper.text()).toBe('cred')
    expectOnlySafeLinks(wrapper)
  })

  it('renders ![pixel](https://...) as a [Image: pixel] link with zero img elements', () => {
    const blocks = parseSafeMarkdown('![pixel](https://evil.example/track.png)')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    const image = blocks[0]!.tokens.find((t) => t.kind === 'link')
    expect(image).toBeDefined()
    expect(image && 'label' in image && image.label).toBe('[Image: pixel]')

    const wrapper = mount(SafeMarkdown, {
      props: { source: '![pixel](https://evil.example/track.png)' },
    })
    expect(wrapper.element.querySelectorAll('img')).toHaveLength(0)
    const anchor = wrapper.find('a')
    expect(anchor.exists()).toBe(true)
    expect(anchor.text()).toBe('[Image: pixel]')
    expect(anchor.attributes('target')).toBe('_blank')
  })

  it('renders bad-URL images as plain text', () => {
    const blocks = parseSafeMarkdown('![bad](javascript:alert(1))')
    if (blocks[0]!.kind !== 'paragraph') throw new Error('expected paragraph')
    expect(blocks[0]!.tokens.every((t) => t.kind !== 'link')).toBe(true)
    expect(collectText(blocks[0]!.tokens)).toContain('[Image: bad]')

    const wrapper = mount(SafeMarkdown, {
      props: { source: '![bad](javascript:alert(1))' },
    })
    expect(wrapper.element.querySelectorAll('img')).toHaveLength(0)
    expect(wrapper.findAll('a')).toHaveLength(0)
    expect(wrapper.text()).toContain('[Image: bad]')
  })
})

describe('parseSafeMarkdown DoS bounds', () => {
  it('truncates a 50,000-character input to MAX_MARKDOWN_CHARS ending with …, well under 500ms', () => {
    const input = 'x'.repeat(50_000)
    const startedAt = Date.now()
    const blocks = parseSafeMarkdown(input)
    const elapsed = Date.now() - startedAt

    expect(elapsed).toBeLessThan(500)
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.kind).toBe('paragraph')
    if (blocks[0]!.kind !== 'paragraph') return

    const text = collectText(blocks[0]!.tokens)
    expect(text.endsWith('…')).toBe(true)
    expect(text.length).toBe(MAX_MARKDOWN_CHARS)
    expect(blocks.length).toBeLessThanOrEqual(MAX_BLOCKS)
  })

  it('caps 300 paragraphs at MAX_BLOCKS', () => {
    const input = Array.from({ length: 300 }, (_, i) => `paragraph ${i}`).join('\n\n')
    const blocks = parseSafeMarkdown(input)
    expect(blocks.length).toBeLessThanOrEqual(MAX_BLOCKS)
    expect(blocks.length).toBeGreaterThan(0)
    for (const block of blocks) {
      expect(['heading', 'paragraph', 'code', 'list', 'blockquote', 'hr']).toContain(block.kind)
    }
  })

  it('caps a long inline token sequence at MAX_INLINE_TOKENS', () => {
    const input = '**a** '.repeat(600)
    const startedAt = Date.now()
    const blocks = parseSafeMarkdown(input)
    const elapsed = Date.now() - startedAt

    expect(elapsed).toBeLessThan(500)
    expect(blocks.length).toBeGreaterThan(0)
    for (const block of blocks) {
      if (block.kind === 'paragraph' || block.kind === 'heading' || block.kind === 'blockquote') {
        expect(countInlineTokens(block.tokens)).toBeLessThanOrEqual(MAX_INLINE_TOKENS)
      }
      if (block.kind === 'list') {
        for (const item of block.items) {
          expect(countInlineTokens(item.tokens)).toBeLessThanOrEqual(MAX_INLINE_TOKENS)
        }
      }
    }
  })

  it('does not hang on adversarial repeated punctuation lines', () => {
    const input = Array.from({ length: 2_000 }, (_, i) => `${'**'}${'a'.repeat(i % 40)}${'**'}`).join('\n')
    const startedAt = Date.now()
    const blocks = parseSafeMarkdown(input)
    expect(Date.now() - startedAt).toBeLessThan(500)
    expect(blocks.length).toBeLessThanOrEqual(MAX_BLOCKS)
  })

  it('stays linear-time on unmatched inline openers, nested links and whitespace/U+2028 payloads', () => {
    const nestedLinks = '['.repeat(8_192) + ']('.repeat(8_192) + ')'.repeat(8_192)
    const payloads = [
      '['.repeat(MAX_MARKDOWN_CHARS),
      ' *a'.repeat(10_922),
      '(_a'.repeat(10_922),
      '`'.repeat(MAX_MARKDOWN_CHARS),
      '```\nx' + ' '.repeat(32_000) + 'x',
      '#' + ' '.repeat(32_000) + '\u2028',
      nestedLinks,
    ]
    for (const payload of payloads) {
      const startedAt = Date.now()
      parseSafeMarkdownDoc(payload)
      expect(Date.now() - startedAt).toBeLessThan(200)
    }

    const thirtyStarted = Date.now()
    const comments = Array.from({ length: 30 }, () => '(_a'.repeat(10_922))
    for (const comment of comments) {
      parseSafeMarkdownDoc(comment)
    }
    expect(Date.now() - thirtyStarted).toBeLessThan(750)

    const thirtyNestedStarted = Date.now()
    const nestedComments = Array.from({ length: 30 }, () => nestedLinks)
    for (const comment of nestedComments) {
      parseSafeMarkdownDoc(comment)
    }
    expect(Date.now() - thirtyNestedStarted).toBeLessThan(750)
  })

  it('stays linear-time on adversarial star runs, quoted titles and deep indents', () => {
    const starStarted = Date.now()
    parseSafeMarkdownDoc('**a* '.repeat(6000))
    expect(Date.now() - starStarted).toBeLessThan(200)

    const titleStarted = Date.now()
    parseSafeMarkdownDoc('[t](https://a.example "x \\"y\\" z") '.repeat(2000))
    parseSafeMarkdownDoc('[t](https://a.example "t")'.repeat(600))
    parseSafeMarkdownDoc('[' + '[t](https://a.example "t")'.repeat(200) + '](https://a.example)')
    expect(Date.now() - titleStarted).toBeLessThan(200)

    const indentStarted = Date.now()
    parseSafeMarkdownDoc(' '.repeat(4096) + '- a')
    parseSafeMarkdownDoc('- a\n' + ' '.repeat(4096) + '- b')
    expect(Date.now() - indentStarted).toBeLessThan(200)

    const thirtyStarted = Date.now()
    for (let i = 0; i < 30; i++) {
      parseSafeMarkdownDoc('**a* '.repeat(6000))
    }
    expect(Date.now() - thirtyStarted).toBeLessThan(750)
  })

  it('caps list items at MAX_LIST_ITEMS and marks document truncated', () => {
    const input = '- \n'.repeat(10_922)
    const startedAt = Date.now()
    const doc = parseSafeMarkdownDoc(input)
    expect(Date.now() - startedAt).toBeLessThan(100)
    expect(doc.truncated).toBe(true)

    const wrapper = mount(SafeMarkdown, { props: { source: input } })
    expect(wrapper.findAll('li')).toHaveLength(MAX_LIST_ITEMS)
    expect(wrapper.find('.md-truncated').exists()).toBe(true)
    expect(wrapper.find('.md-truncated').text()).toContain('Content truncated.')
  })

  it('keeps the blocks that follow a list capped at MAX_LIST_ITEMS', () => {
    const list = Array.from({ length: MAX_LIST_ITEMS + 5 }, (_, i) => `- item ${i}`).join('\n')
    const doc = parseSafeMarkdownDoc([list, 'after paragraph', '```\nafter code\n```'].join('\n\n'))

    expect(doc.truncated).toBe(true)
    expect(doc.blocks.map((b) => b.kind)).toEqual(['list', 'paragraph', 'code'])

    const [first, paragraph, code] = doc.blocks
    expect(first?.kind === 'list' && first.items).toHaveLength(MAX_LIST_ITEMS)
    expect(paragraph?.kind === 'paragraph' && collectText(paragraph.tokens)).toBe('after paragraph')
    expect(code?.kind === 'code' && code.text).toBe('after code')
  })

  it('does not emit an empty list or consume a block slot past MAX_LIST_ITEMS', () => {
    const first = Array.from({ length: MAX_LIST_ITEMS + 3 }, (_, i) => `- item ${i}`).join('\n')
    const second = Array.from({ length: 3 }, (_, i) => `- more ${i}`).join('\n')
    const doc = parseSafeMarkdownDoc([first, second, 'tail paragraph'].join('\n\n'))

    expect(doc.truncated).toBe(true)
    expect(doc.blocks.map((b) => b.kind)).toEqual(['list', 'paragraph'])
    const [list, tail] = doc.blocks
    if (list?.kind !== 'list') throw new Error('expected list')
    expect(list.items).toHaveLength(MAX_LIST_ITEMS)
    expect(tail?.kind === 'paragraph' && collectText(tail.tokens)).toBe('tail paragraph')

    const wrapper = mount(SafeMarkdown, { props: { source: [first, second].join('\n\n') } })
    expect(wrapper.findAll('ul')).toHaveLength(1)
    expect(wrapper.findAll('li')).toHaveLength(MAX_LIST_ITEMS)
  })

  it('does not split a surrogate pair when truncating at MAX_MARKDOWN_CHARS', () => {
    const input = 'x'.repeat(MAX_MARKDOWN_CHARS - 2) + '😀' + 'tail'
    const doc = parseSafeMarkdownDoc(input)
    expect(doc.truncated).toBe(true)

    const block = doc.blocks[0]
    expect(block?.kind).toBe('paragraph')
    if (block?.kind !== 'paragraph') return

    const text = collectText(block.tokens)
    expect(text.endsWith('…')).toBe(true)
    expect(text.length).toBeLessThanOrEqual(MAX_MARKDOWN_CHARS)
    const beforeEllipsis = text.charCodeAt(text.length - 2)
    expect(beforeEllipsis >= 0xd800 && beforeEllipsis <= 0xdbff).toBe(false)
  })

  it('reserves the parent link slot at the MAX_INLINE_TOKENS edge', () => {
    const doc = parseSafeMarkdownDoc(
      'x' + ' `a`'.repeat(MAX_INLINE_TOKENS / 2 - 1) + ' [kept](https://example.com)',
    )
    expect(doc.truncated).toBe(true)
    const lastBlock = doc.blocks[doc.blocks.length - 1]
    expect(lastBlock?.kind).toBe('paragraph')
    if (lastBlock?.kind !== 'paragraph') return
    const link = lastBlock.tokens.find((t) => t.kind === 'link')
    expect(link).toBeDefined()
    if (link?.kind === 'link') {
      expect(link.children).toHaveLength(0)
    }
    expect(countInlineTokens(lastBlock.tokens)).toBeLessThanOrEqual(MAX_INLINE_TOKENS)
  })

  it('shows truncation footer with validated externalUrl and preserves parent strong node', () => {
    const tooManyChars = 'x'.repeat(MAX_MARKDOWN_CHARS + 50)
    const docChars = parseSafeMarkdownDoc(tooManyChars)
    expect(docChars.truncated).toBe(true)

    const tooManyBlocks = Array.from({ length: MAX_BLOCKS + 10 }, (_, i) => `p${i}`).join('\n\n')
    const docBlocks = parseSafeMarkdownDoc(tooManyBlocks)
    expect(docBlocks.truncated).toBe(true)

    const withLink = mount(SafeMarkdown, {
      props: {
        source: tooManyBlocks,
        externalUrl: 'https://github.com/websanya/pr-horizon/issues/1',
      },
    })
    const trunc = withLink.find('.md-truncated')
    expect(trunc.exists()).toBe(true)
    expect(trunc.text()).toContain('Content truncated.')
    const link = trunc.find('a')
    expect(link.exists()).toBe(true)
    expect(link.attributes('href')).toBe('https://github.com/websanya/pr-horizon/issues/1')
    expect(link.text()).toBe('Read full text on GitHub')

    const withBadLink = mount(SafeMarkdown, {
      props: {
        source: tooManyBlocks,
        externalUrl: 'javascript:alert(1)',
      },
    })
    expect(withBadLink.find('.md-truncated').exists()).toBe(true)
    expect(withBadLink.find('.md-truncated a').exists()).toBe(false)

    // Parent strong node at token 799 (slot 800 reserved) must remain even when its child hits the cap.
    const edgeTokens = parseSafeMarkdownDoc('**x** '.repeat(MAX_INLINE_TOKENS) + '**last**')
    expect(edgeTokens.truncated).toBe(true)
    const edgeNear = parseSafeMarkdownDoc('x' + ' `a`'.repeat(MAX_INLINE_TOKENS / 2 - 1) + ' **kept**')
    expect(edgeNear.truncated).toBe(true)
    const lastBlock = edgeNear.blocks[edgeNear.blocks.length - 1]
    expect(lastBlock?.kind).toBe('paragraph')
    if (lastBlock?.kind === 'paragraph') {
      const strong = lastBlock.tokens.find((t) => t.kind === 'strong')
      expect(strong).toBeDefined()
      if (strong?.kind === 'strong') {
        expect(strong.children).toHaveLength(0)
      }
    }
  })
})

describe('SafeMarkdown compact prop', () => {
  it('adds compact class when compact is true', () => {
    const wrapper = mount(SafeMarkdown, {
      props: { source: 'hello', compact: true },
    })
    const root = wrapper.find('.safe-md')
    expect(root.exists()).toBe(true)
    expect(root.classes()).toContain('compact')
  })

  it('omits compact class by default', () => {
    const wrapper = mount(SafeMarkdown, { props: { source: 'hello' } })
    const root = wrapper.find('.safe-md')
    expect(root.exists()).toBe(true)
    expect(root.classes()).not.toContain('compact')
  })
})

describe('SafeMarkdown nullish source renders empty container', () => {
  it('renders an empty .safe-md div for null/undefined/empty source', () => {
    for (const source of [null, undefined, '']) {
      const wrapper = mount(SafeMarkdown, { props: { source } })
      expect(wrapper.find('.safe-md').exists()).toBe(true)
      expect(wrapper.find('.safe-md').element.children).toHaveLength(0)
    }
  })
})

describe('safeMarkdown edge cases', () => {
  const esc = (s: string): string =>
    s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')

  const inlineHtml = (tokens: InlineToken[]): string => {
    let out = ''
    for (const t of tokens) {
      if (t.kind === 'text') out += esc(t.text)
      else if (t.kind === 'code') out += '<code>' + esc(t.text) + '</code>'
      else if (t.kind === 'br') out += '<br>'
      else if (t.kind === 'strong') out += '<strong>' + inlineHtml(t.children) + '</strong>'
      else if (t.kind === 'em') out += '<em>' + inlineHtml(t.children) + '</em>'
      else out += '<a href="' + esc(t.href) + '">' + (t.children === undefined ? esc(t.label) : inlineHtml(t.children)) + '</a>'
    }
    return out
  }

  const listHtml = (block: ListBlock): string => {
    const open = block.ordered
      ? (block.start === 1 ? '<ol>' : '<ol start="' + block.start + '">')
      : '<ul>'
    let out = open
    for (const item of block.items) {
      out += '<li>' + inlineHtml(item.tokens)
      if (item.children !== undefined) for (const child of item.children) out += listHtml(child)
      out += '</li>'
    }
    return out + (block.ordered ? '</ol>' : '</ul>')
  }

  const blocksHtml = (blocks: BlockNode[]): string =>
    blocks.map((b) => {
      if (b.kind === 'list') return listHtml(b)
      if (b.kind === 'code') return '<pre><code>' + esc(b.text) + '</code></pre>'
      if (b.kind === 'hr') return '<hr>'
      if (b.kind === 'heading') return '<h' + b.level + '>' + inlineHtml(b.tokens) + '</h' + b.level + '>'
      if (b.kind === 'blockquote') return '<blockquote>' + inlineHtml(b.tokens) + '</blockquote>'
      return '<p>' + inlineHtml(b.tokens) + '</p>'
    }).join('')

  const html = (src: string): string => blocksHtml(parseSafeMarkdownDoc(src).blocks)

  it('nests a tab-indented sublist under its parent', () => {
    expect(html('- parent\n\t- subitem\n\t- subitem 2')).toBe(
      '<ul><li>parent<ul><li>subitem</li><li>subitem 2</li></ul></li></ul>',
    )
  })

  it('keeps a 4-column tab-indented line a paragraph, not a list', () => {
    const doc = parseSafeMarkdownDoc('\t- top')
    expect(doc.blocks).toHaveLength(1)
    expect(doc.blocks[0]).toMatchObject({
      kind: 'paragraph',
      tokens: [{ kind: 'text', text: '\t- top' }],
    })
  })

  it('leaves inline tabs and fenced code bodies untouched', () => {
    expect(html('a\tb')).toBe('<p>a\tb</p>')
    expect(html('```\n\t- x\n```')).toBe('<pre><code>\t- x</code></pre>')
  })

  it('ignores parens inside quoted link titles', () => {
    expect(html('[docs](https://example.com/a "note :)")')).toBe(
      '<p><a href="https://example.com/a">docs</a></p>',
    )
    expect(html("[docs](https://example.com/a 'note (1')")).toBe(
      '<p><a href="https://example.com/a">docs</a></p>',
    )
  })

  it('does not enter quote mode in unrelated prose', () => {
    expect(html('"don\'t" (ok) then [docs](https://example.com/a "note :)") done')).toBe(
      '<p>"don\'t" (ok) then <a href="https://example.com/a">docs</a> done</p>',
    )
  })

  it('opens em first when an inner strong closes before it', () => {
    expect(html('***bold** tail*')).toBe('<p><em><strong>bold</strong> tail</em></p>')
    expect(html('***a***')).toBe('<p><strong><em>a</em></strong></p>')
  })

  it('keeps the strong-first shape and literal star runs', () => {
    expect(html('***em* bold**')).toBe('<p><strong><em>em</em> bold</strong></p>')
    expect(html('a****b')).toBe('<p>a****b</p>')
    expect(html('ghp_****')).toBe('<p>ghp_****</p>')
  })

  it('keeps mixed tab-stop items at the same indent as siblings', () => {
    expect(html('- parent\n\t- a\n  \t- b')).toBe(
      '<ul><li>parent<ul><li>a</li><li>b</li></ul></li></ul>',
    )
  })

  it('preserves valid links inside or after malformed ](...) text', () => {
    expect(html("[1](see Bob's note) and [docs](https://example.com/a)")).toBe(
      '<p>[1](see Bob\'s note) and <a href="https://example.com/a">docs</a></p>',
    )
    expect(html('[note](see [docs](https://example.com/a))')).toBe(
      '<p>[note](see <a href="https://example.com/a">docs</a>)</p>',
    )
    expect(html('[a](b (c) [docs](https://example.com/a)')).toBe(
      '<p>[a](b (c) <a href="https://example.com/a">docs</a></p>',
    )
    expect(html("[a]( https://example.com/it's)")).toBe(
      '<p><a href="https://example.com/it\'s">a</a></p>',
    )
    expect(html('[a](https://example.com "t \\`c`")')).toBe(
      '<p><a href="https://example.com/">a</a></p>',
    )
  })

  it('does not steal a later emphasis closer or open em after whitespace in *** runs', () => {
    expect(html('***Note:** use *foo* here')).toContain('<em>foo</em>')
    expect(html('*** foo** bar*')).not.toContain('<em><strong> foo</strong>')
  })

  it('stays linear on adversarial unterminated titles', () => {
    const src = '[a](x "'.repeat(5000)
    const t0 = performance.now()
    const doc = parseSafeMarkdownDoc(src)
    const ms = performance.now() - t0
    expect(ms).toBeLessThan(500)
    const out = blocksHtml(doc.blocks)
    expect(doc.blocks).toHaveLength(1)
    expect(doc.blocks[0]!.kind).toBe('paragraph')
    expect(out).not.toContain('<a ')
    expect(out).not.toContain('<em>')
    expect(out).not.toContain('<strong>')
  })
})
