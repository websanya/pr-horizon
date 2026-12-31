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
  type InlineToken,
} from '../app/utils/safeMarkdown'

function countInlineTokens(tokens: InlineToken[]): number {
  return tokens.reduce(
    (total, token) =>
      total + 1 + ('children' in token ? countInlineTokens(token.children) : 0),
    0,
  )
}

function collectText(tokens: InlineToken[]): string {
  return tokens
    .map((token) => {
      if ('text' in token) return token.text
      if ('children' in token) return collectText(token.children)
      if ('label' in token) return token.label
      return ''
    })
    .join('')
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

  it('nests strong and emphasis cleanly', () => {
    const both = mount(SafeMarkdown, { props: { source: '***both***' } })
    expect(both.find('strong em').exists()).toBe(true)
    expect(both.find('strong em').text()).toBe('both')

    const mixed = mount(SafeMarkdown, { props: { source: '*italic with **bold** inside*' } })
    expect(mixed.find('em strong').exists()).toBe(true)
    expect(mixed.find('em strong').text()).toBe('bold')
    expect(mixed.find('em').text()).toBe('italic with bold inside')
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
