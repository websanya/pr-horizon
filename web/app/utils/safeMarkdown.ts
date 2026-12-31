import { safeExternalUrl } from '../composables/useFormat'

export const MAX_MARKDOWN_CHARS = 32_768
export const MAX_BLOCKS = 200
export const MAX_LIST_ITEMS = 200
export const MAX_INLINE_TOKENS = 800
const MAX_INLINE_DEPTH = 8

export type InlineToken =
  | { kind: 'text'; text: string }
  | { kind: 'code'; text: string }
  | { kind: 'strong'; children: InlineToken[] }
  | { kind: 'em'; children: InlineToken[] }
  | { kind: 'link'; label: string; href: string }
  | { kind: 'br' }

export type BlockNode =
  | { kind: 'heading'; level: 1 | 2 | 3 | 4 | 5 | 6; tokens: InlineToken[] }
  | { kind: 'paragraph'; tokens: InlineToken[] }
  | { kind: 'code'; lang: string; text: string }
  | {
      kind: 'list'
      ordered: boolean
      start: number
      items: { checked: boolean | null; tokens: InlineToken[] }[]
    }
  | { kind: 'blockquote'; tokens: InlineToken[] }
  | { kind: 'hr' }

export interface SafeMarkdownDoc {
  blocks: BlockNode[]
  truncated: boolean
}

/** Per-document counters, threaded through every recursive call. */
interface Budget {
  blocks: number
  listItems: number
  inline: number
  truncated: boolean
}

interface LinkLike {
  label: string
  href: string
  end: number
}

interface CodeSpanInfo {
  closePos: number
  run: number
}

interface InlineCtx {
  src: string
  n: number
  budget: Budget
  inCode: Uint8Array
  codeClose: Map<number, CodeSpanInfo>
  matchingBracket: Int32Array
  matchingParen: Int32Array
  nextWs: Int32Array
  nextSingleStarClose: Int32Array
  nextDoubleStarClose: Int32Array
  nextUnderscoreClose: Int32Array
}

function isHws(code: number): boolean {
  return code === 32 || code === 9
}

function isDigit(code: number): boolean {
  return code >= 48 && code <= 57
}

const UNICODE_WORD_RE = /[\p{L}\p{N}_]/u

function isWordAt(src: string, idx: number): boolean {
  if (idx < 0 || idx >= src.length) return false
  const code = src.charCodeAt(idx)
  if (code < 128) return isWordCode(code)
  return UNICODE_WORD_RE.test(src[idx]!)
}

function isWordCode(code: number): boolean {
  return (
    (code >= 48 && code <= 57)
    || (code >= 65 && code <= 90)
    || (code >= 97 && code <= 122)
    || code === 95
  )
}

function trimAsciiEnd(s: string): string {
  let end = s.length
  while (end > 0 && isHws(s.charCodeAt(end - 1))) end--
  return end === s.length ? s : s.slice(0, end)
}

function trimAscii(s: string): string {
  let start = 0
  let end = s.length
  while (start < end && isHws(s.charCodeAt(start))) start++
  while (end > start && isHws(s.charCodeAt(end - 1))) end--
  return start === 0 && end === s.length ? s : s.slice(start, end)
}

function leadingIndent(line: string): number {
  let count = 0
  while (count < line.length && line.charCodeAt(count) === 32) {
    count++
    if (count >= 4) return -1
  }
  return count
}

function addToken(out: InlineToken[], token: InlineToken, budget: Budget): boolean {
  if (budget.inline >= MAX_INLINE_TOKENS) {
    budget.truncated = true
    return false
  }
  out.push(token)
  budget.inline++
  return true
}

/** Tokens returned by parseInline were already counted at creation time. */
function appendParsed(target: InlineToken[], tokens: InlineToken[]): void {
  for (const token of tokens) target.push(token)
}

function buildInlineCtx(src: string, budget: Budget): InlineCtx {
  const n = src.length
  const inCode = new Uint8Array(n)
  const codeClose = new Map<number, CodeSpanInfo>()

  // Pass 1: maximal backtick runs and left-to-right matching in O(n).
  const runsPos: number[] = []
  const runsLen: number[] = []
  for (let i = 0; i < n;) {
    if (src.charCodeAt(i) !== 96) {
      i++
      continue
    }
    let end = i + 1
    while (end < n && src.charCodeAt(end) === 96) end++
    runsPos.push(i)
    runsLen.push(end - i)
    i = end
  }

  const runCount = runsPos.length
  const nextSameLen = new Int32Array(runCount).fill(-1)
  const lastByLen = new Map<number, number>()
  for (let r = runCount - 1; r >= 0; r--) {
    const len = runsLen[r]!
    const nextIdx = lastByLen.get(len)
    if (nextIdx !== undefined) nextSameLen[r] = nextIdx
    lastByLen.set(len, r)
  }

  for (let r = 0; r < runCount;) {
    const matchIdx = nextSameLen[r]!
    if (matchIdx >= 0) {
      const openPos = runsPos[r]!
      const closePos = runsPos[matchIdx]!
      const len = runsLen[r]!
      codeClose.set(openPos, { closePos, run: len })
      const spanEnd = closePos + len
      for (let p = openPos; p < spanEnd; p++) inCode[p] = 1
      r = matchIdx + 1
    } else {
      r++
    }
  }

  // Pass 2: brackets, parens, next whitespace index, and link destination mask in O(n).
  const matchingBracket = new Int32Array(n).fill(-1)
  const matchingParen = new Int32Array(n).fill(-1)
  const bracketStack: number[] = []
  const parenStack: number[] = []
  for (let k = 0; k < n; k++) {
    if (inCode[k]) continue
    const code = src.charCodeAt(k)
    if (code === 91) {
      bracketStack.push(k)
    } else if (code === 93) {
      const open = bracketStack.pop()
      if (open !== undefined) matchingBracket[open] = k
    } else if (code === 40) {
      parenStack.push(k)
    } else if (code === 41) {
      const open = parenStack.pop()
      if (open !== undefined) matchingParen[open] = k
    }
  }

  const nextWs = new Int32Array(n + 1).fill(n)
  for (let k = n - 1; k >= 0; k--) {
    nextWs[k] = isHws(src.charCodeAt(k)) ? k : nextWs[k + 1]!
  }

  const inLinkDest = new Uint8Array(n)
  const destDelta = new Int32Array(n + 1)
  for (let k = 0; k < n; k++) {
    const cb = matchingBracket[k]!
    if (cb < 0) continue
    const openParen = cb + 1
    if (openParen >= n || inCode[openParen] || src.charCodeAt(openParen) !== 40) continue
    const cp = matchingParen[openParen]!
    if (cp < 0) continue
    let hs = openParen + 1
    let he = cp
    while (hs < he && isHws(src.charCodeAt(hs))) hs++
    while (he > hs && isHws(src.charCodeAt(he - 1))) he--
    if (hs < he && src.charCodeAt(hs) === 60 && src.charCodeAt(he - 1) === 62) {
      hs++
      he--
    }
    if (nextWs[hs]! >= he) {
      destDelta[openParen]! += 1
      destDelta[cp + 1]! -= 1
    }
  }
  for (let k = 0, open = 0; k < n; k++) {
    open += destDelta[k]!
    if (open > 0) inLinkDest[k] = 1
  }

  // Pass 3: emphasis closer candidates and right-to-left next-closer tables in O(n).
  const isSingleStarCloser = new Uint8Array(n)
  const isDoubleStarCloser = new Uint8Array(n)
  const isUnderscoreCloser = new Uint8Array(n)

  for (let i = 0; i < n;) {
    if (inCode[i] || inLinkDest[i]) {
      i++
      continue
    }
    const code = src.charCodeAt(i)
    if (code === 42) {
      let end = i + 1
      while (end < n && !inCode[end] && !inLinkDest[end] && src.charCodeAt(end) === 42) end++
      if (i > 0 && !isHws(src.charCodeAt(i - 1))) {
        const len = end - i
        if (len % 2 === 1) isSingleStarCloser[i] = 1
        if (len >= 2) isDoubleStarCloser[end - 2] = 1
      }
      i = end
      continue
    }
    if (code === 95) {
      const prev = i > 0 ? src.charCodeAt(i - 1) : 0
      if (i > 0 && !isHws(prev) && prev !== 95 && !isWordAt(src, i + 1)) {
        isUnderscoreCloser[i] = 1
      }
    }
    i++
  }

  const nextSingleStarClose = new Int32Array(n + 1).fill(-1)
  const nextDoubleStarClose = new Int32Array(n + 1).fill(-1)
  const nextUnderscoreClose = new Int32Array(n + 1).fill(-1)
  for (let k = n - 1; k >= 0; k--) {
    nextSingleStarClose[k] = isSingleStarCloser[k] ? k : nextSingleStarClose[k + 1]!
    nextDoubleStarClose[k] = isDoubleStarCloser[k] ? k : nextDoubleStarClose[k + 1]!
    nextUnderscoreClose[k] = isUnderscoreCloser[k] ? k : nextUnderscoreClose[k + 1]!
  }

  return {
    src,
    n,
    budget,
    inCode,
    codeClose,
    matchingBracket,
    matchingParen,
    nextWs,
    nextSingleStarClose,
    nextDoubleStarClose,
    nextUnderscoreClose,
  }
}

function parseLinkAt(ctx: InlineCtx, openBracket: number, end: number): LinkLike | null {
  const cb = ctx.matchingBracket[openBracket]!
  if (cb < 0 || cb + 1 >= end || ctx.inCode[cb + 1] || ctx.src.charCodeAt(cb + 1) !== 40) return null
  const cp = ctx.matchingParen[cb + 1]!
  if (cp < 0 || cp >= end) return null

  let hs = cb + 2
  let he = cp
  while (hs < he && isHws(ctx.src.charCodeAt(hs))) hs++
  while (he > hs && isHws(ctx.src.charCodeAt(he - 1))) he--
  if (hs < he && ctx.src.charCodeAt(hs) === 60 && ctx.src.charCodeAt(he - 1) === 62) {
    hs++
    he--
  }
  if (ctx.nextWs[hs]! < he) return null

  let label: string
  if (
    openBracket + 2 < cb
    && ctx.src.charCodeAt(openBracket + 1) === 33
    && ctx.src.charCodeAt(openBracket + 2) === 91
  ) {
    const icb = ctx.matchingBracket[openBracket + 2]!
    if (
      icb > 0
      && icb + 1 < cb
      && ctx.src.charCodeAt(icb + 1) === 40
      && ctx.matchingParen[icb + 1] === cb - 1
    ) {
      const alt = ctx.src.slice(openBracket + 3, icb).trim()
      label = '[Image: ' + (alt.length > 0 ? alt : 'image') + ']'
    } else {
      label = ctx.src.slice(openBracket + 1, cb)
    }
  } else {
    label = ctx.src.slice(openBracket + 1, cb)
  }

  return {
    label,
    href: ctx.src.slice(hs, he),
    end: cp + 1,
  }
}

function parseInlineRange(ctx: InlineCtx, start: number, end: number, depth: number): InlineToken[] {
  const { src, n, budget } = ctx
  const out: InlineToken[] = []
  let buf = ''
  let i = start

  const flush = (): boolean => {
    if (buf.length === 0) return true
    const ok = addToken(out, { kind: 'text', text: buf }, budget)
    buf = ''
    return ok
  }

  while (i < end) {
    if (budget.inline >= MAX_INLINE_TOKENS) {
      budget.truncated = true
      return out
    }
    const ch = src[i] ?? ''
    const code = src.charCodeAt(i)
    const nextCode = i + 1 < end ? src.charCodeAt(i + 1) : 0

    // ![alt](url) never emits an image element, only a link or plain text.
    if (code === 33 && nextCode === 91) {
      const image = parseLinkAt(ctx, i + 1, end)
      if (image !== null) {
        if (!flush()) return out
        const alt = image.label.trim()
        const label = '[Image: ' + (alt.length > 0 ? alt : 'image') + ']'
        const href = safeExternalUrl(image.href)
        if (href !== null) {
          if (!addToken(out, { kind: 'link', label, href }, budget)) return out
        } else if (!addToken(out, { kind: 'text', text: label }, budget)) {
          return out
        }
        i = image.end
        continue
      }
      buf += ch
      i++
      continue
    }

    // [label](url) including badge links [![alt](img)](target).
    if (code === 91) {
      const link = parseLinkAt(ctx, i, end)
      if (link !== null) {
        if (!flush()) return out
        const href = safeExternalUrl(link.href)
        if (href !== null) {
          if (!addToken(out, { kind: 'link', label: link.label, href }, budget)) return out
        } else if (link.label.length > 0 && !addToken(out, { kind: 'text', text: link.label }, budget)) {
          return out
        }
        i = link.end
        continue
      }
      buf += ch
      i++
      continue
    }

    // `code`: raw run matching, literal content.
    if (code === 96) {
      const span = ctx.codeClose.get(i)
      if (span !== undefined && span.closePos + span.run <= end) {
        if (!flush()) return out
        let content = src.slice(i + span.run, span.closePos)
        if (
          content.length > 1
          && content.startsWith(' ')
          && content.endsWith(' ')
          && content.trim().length > 0
        ) {
          content = content.slice(1, -1)
        }
        if (!addToken(out, { kind: 'code', text: content }, budget)) return out
        i = span.closePos + span.run
        continue
      }
      while (i < end && src.charCodeAt(i) === 96) {
        buf += '`'
        i++
      }
      continue
    }

    if (depth < MAX_INLINE_DEPTH) {
      // **strong**
      if (code === 42 && nextCode === 42 && i + 2 < end && !isHws(src.charCodeAt(i + 2))) {
        const close = i + 3 <= n ? ctx.nextDoubleStarClose[i + 3]! : -1
        if (close >= i + 2 && close + 2 <= end) {
          if (!flush()) return out
          if (budget.inline >= MAX_INLINE_TOKENS) {
            budget.truncated = true
            return out
          }
          // Reserve parent slot before recursing so the parent node is never dropped.
          budget.inline++
          const children = parseInlineRange(ctx, i + 2, close, depth + 1)
          out.push({ kind: 'strong', children })
          i = close + 2
          continue
        }
        buf += '**'
        i += 2
        continue
      }

      // *em* (intraword allowed for asterisks).
      if (code === 42 && nextCode !== 42 && i + 1 < end && !isHws(nextCode)) {
        const close = i + 2 <= n ? ctx.nextSingleStarClose[i + 2]! : -1
        if (close >= i + 2 && close < end) {
          if (!flush()) return out
          if (budget.inline >= MAX_INLINE_TOKENS) {
            budget.truncated = true
            return out
          }
          budget.inline++
          const children = parseInlineRange(ctx, i + 1, close, depth + 1)
          out.push({ kind: 'em', children })
          i = close + 1
          continue
        }
        buf += ch
        i++
        continue
      }

      // _em_ (word-boundary guard keeps snake_case_names and __dunders__ plain).
      if (
        code === 95
        && nextCode !== 95
        && i + 1 < end
        && !isHws(nextCode)
        && !isWordAt(src, i - 1)
      ) {
        const close = i + 2 <= n ? ctx.nextUnderscoreClose[i + 2]! : -1
        if (close >= i + 2 && close < end) {
          if (!flush()) return out
          if (budget.inline >= MAX_INLINE_TOKENS) {
            budget.truncated = true
            return out
          }
          budget.inline++
          const children = parseInlineRange(ctx, i + 1, close, depth + 1)
          out.push({ kind: 'em', children })
          i = close + 1
          continue
        }
        buf += ch
        i++
        continue
      }
    }

    // Everything else (including any raw tag-like text) stays literal.
    buf += ch
    i++
  }

  flush()
  return out
}

function parseInline(src: string, budget: Budget): InlineToken[] {
  if (src.length === 0) return []
  if (budget.inline >= MAX_INLINE_TOKENS) {
    budget.truncated = true
    return []
  }
  const ctx = buildInlineCtx(src, budget)
  return parseInlineRange(ctx, 0, src.length, 0)
}

function matchFence(line: string): { ch: string; lang: string; len: number } | null {
  const pos = leadingIndent(line)
  if (pos < 0 || pos >= line.length) return null
  const chCode = line.charCodeAt(pos)
  if (chCode !== 96 && chCode !== 126) return null
  let end = pos + 1
  while (end < line.length && line.charCodeAt(end) === chCode) end++
  const len = end - pos
  if (len < 3) return null
  if (chCode === 96 && line.indexOf('`', end) !== -1) return null
  return { ch: line[pos]!, lang: trimAscii(line.slice(end)), len }
}

function isClosingFence(line: string, ch: string, len: number): boolean {
  const pos = leadingIndent(line)
  if (pos < 0 || pos >= line.length) return false
  const chCode = ch.charCodeAt(0)
  let end = pos
  while (end < line.length && line.charCodeAt(end) === chCode) end++
  if (end - pos < len) return false
  while (end < line.length) {
    if (!isHws(line.charCodeAt(end))) return false
    end++
  }
  return true
}

function matchHeading(line: string): { level: 1 | 2 | 3 | 4 | 5 | 6; text: string } | null {
  const pos = leadingIndent(line)
  if (pos < 0 || pos >= line.length || line.charCodeAt(pos) !== 35) return null
  let end = pos + 1
  while (end < line.length && line.charCodeAt(end) === 35 && end - pos <= 6) end++
  const level = end - pos
  if (level > 6) return null
  if (end < line.length && !isHws(line.charCodeAt(end))) return null
  let textStart = end
  while (textStart < line.length && isHws(line.charCodeAt(textStart))) textStart++
  return { level: level as 1 | 2 | 3 | 4 | 5 | 6, text: trimAsciiEnd(line.slice(textStart)) }
}

function isHr(line: string): boolean {
  const pos = leadingIndent(line)
  if (pos < 0 || pos >= line.length) return false
  const chCode = line.charCodeAt(pos)
  if (chCode !== 45 && chCode !== 42 && chCode !== 95) return false
  let count = 0
  for (let k = pos; k < line.length; k++) {
    const c = line.charCodeAt(k)
    if (c === chCode) count++
    else if (!isHws(c)) return false
  }
  return count >= 3
}

function matchQuote(line: string): string | null {
  const pos = leadingIndent(line)
  if (pos < 0 || pos >= line.length || line.charCodeAt(pos) !== 62) return null
  let next = pos + 1
  if (next < line.length && isHws(line.charCodeAt(next))) next++
  return trimAsciiEnd(line.slice(next))
}

function matchUl(line: string): string | null {
  if (isHr(line)) return null
  const pos = leadingIndent(line)
  if (pos < 0 || pos >= line.length) return null
  const c = line.charCodeAt(pos)
  if (c !== 45 && c !== 42 && c !== 43) return null
  if (pos + 1 >= line.length || !isHws(line.charCodeAt(pos + 1))) return null
  let k = pos + 1
  while (k < line.length && isHws(line.charCodeAt(k))) k++
  return trimAsciiEnd(line.slice(k))
}

function matchOl(line: string): { start: number; content: string } | null {
  const pos = leadingIndent(line)
  if (pos < 0 || pos >= line.length) return null
  let dEnd = pos
  while (dEnd < line.length && isDigit(line.charCodeAt(dEnd)) && dEnd - pos <= 9) dEnd++
  const digits = dEnd - pos
  if (digits === 0 || digits > 9) return null
  if (dEnd + 1 >= line.length || line.charCodeAt(dEnd) !== 46 || !isHws(line.charCodeAt(dEnd + 1))) return null
  let k = dEnd + 1
  while (k < line.length && isHws(line.charCodeAt(k))) k++
  return { start: Number(line.slice(pos, dEnd)), content: trimAsciiEnd(line.slice(k)) }
}

function matchTask(content: string): { checked: boolean; content: string } | null {
  if (content.length < 3 || content.charCodeAt(0) !== 91 || content.charCodeAt(2) !== 93) return null
  const mark = content[1]
  if (mark !== ' ' && mark !== 'x' && mark !== 'X') return null
  if (content.length > 3 && !isHws(content.charCodeAt(3))) return null
  let k = 3
  while (k < content.length && isHws(content.charCodeAt(k))) k++
  return { checked: mark !== ' ', content: content.slice(k) }
}

function startsBlock(line: string): boolean {
  return (
    matchFence(line) !== null
    || matchHeading(line) !== null
    || isHr(line)
    || matchQuote(line) !== null
    || matchUl(line) !== null
    || matchOl(line) !== null
  )
}

export function parseSafeMarkdownDoc(input: string | null | undefined): SafeMarkdownDoc {
  if (input === null || input === undefined || input === '') {
    return { blocks: [], truncated: false }
  }

  let source = input.replace(/\r\n?/g, '\n')
  const budget: Budget = { blocks: 0, listItems: 0, inline: 0, truncated: false }
  if (source.length > MAX_MARKDOWN_CHARS) {
    let cut = MAX_MARKDOWN_CHARS - 1
    const last = source.charCodeAt(cut - 1)
    if (last >= 0xd800 && last <= 0xdbff) cut--
    source = source.slice(0, cut) + '…'
    budget.truncated = true
  }

  const lines = source.split('\n')
  const blocks: BlockNode[] = []
  let i = 0

  while (i < lines.length) {
    const line = lines[i] ?? ''

    if (line.trim() === '') {
      i++
      continue
    }

    if (budget.blocks >= MAX_BLOCKS || budget.inline >= MAX_INLINE_TOKENS) {
      budget.truncated = true
      break
    }

    const fence = matchFence(line)
    if (fence !== null) {
      const body: string[] = []
      let j = i + 1
      while (j < lines.length && !isClosingFence(lines[j] ?? '', fence.ch, fence.len)) {
        body.push(lines[j] ?? '')
        j++
      }
      if (j < lines.length) j++
      blocks.push({ kind: 'code', lang: fence.lang, text: body.join('\n') })
      budget.blocks++
      i = j
      continue
    }

    const heading = matchHeading(line)
    if (heading !== null) {
      blocks.push({
        kind: 'heading',
        level: heading.level,
        tokens: parseInline(heading.text, budget),
      })
      budget.blocks++
      i++
      continue
    }

    if (isHr(line)) {
      blocks.push({ kind: 'hr' })
      budget.blocks++
      i++
      continue
    }

    if (matchQuote(line) !== null) {
      const tokens: InlineToken[] = []
      let j = i
      let first = true
      while (j < lines.length) {
        const quoted = matchQuote(lines[j] ?? '')
        if (quoted === null) break
        if (!first && budget.inline >= MAX_INLINE_TOKENS) {
          budget.truncated = true
          break
        }
        if (!first && !addToken(tokens, { kind: 'br' }, budget)) break
        first = false
        appendParsed(tokens, parseInline(quoted, budget))
        j++
      }
      blocks.push({ kind: 'blockquote', tokens })
      budget.blocks++
      i = j
      continue
    }

    const ul = matchUl(line)
    const ol = ul === null ? matchOl(line) : null
    if (ul !== null || ol !== null) {
      const ordered = ol !== null
      const start = ol !== null ? ol.start : 1
      const items: { checked: boolean | null; tokens: InlineToken[] }[] = []
      let j = i
      while (j < lines.length) {
        const rawLine = lines[j] ?? ''
        const nextUl = ordered ? null : matchUl(rawLine)
        const nextOl = ordered ? matchOl(rawLine) : null
        if (ordered ? nextOl === null : nextUl === null) break
        if (budget.inline >= MAX_INLINE_TOKENS) {
          budget.truncated = true
          break
        }
        // Consume lines past the cap: breaking here could leave i unchanged and loop forever.
        if (budget.listItems >= MAX_LIST_ITEMS) {
          budget.truncated = true
          j++
          continue
        }
        let content = ordered ? nextOl!.content : nextUl!
        let checked: boolean | null = null
        if (!ordered) {
          const task = matchTask(content)
          if (task !== null) {
            checked = task.checked
            content = task.content
          }
        }
        const tokens = parseInline(content, budget)
        items.push({ checked, tokens })
        budget.listItems++
        j++
      }
      if (items.length > 0) {
        blocks.push({ kind: 'list', ordered, start, items })
        budget.blocks++
      }
      i = j
      continue
    }

    const para: string[] = []
    let j = i
    while (j < lines.length && (lines[j] ?? '').trim() !== '' && !startsBlock(lines[j] ?? '')) {
      para.push(lines[j] ?? '')
      j++
    }
    const tokens: InlineToken[] = []
    for (let k = 0; k < para.length; k++) {
      if (budget.inline >= MAX_INLINE_TOKENS) {
        budget.truncated = true
        break
      }
      if (k > 0 && !addToken(tokens, { kind: 'br' }, budget)) break
      appendParsed(tokens, parseInline(para[k] ?? '', budget))
    }
    blocks.push({ kind: 'paragraph', tokens })
    budget.blocks++
    i = j
  }

  return { blocks, truncated: budget.truncated }
}

export function parseSafeMarkdown(input: string | null | undefined): BlockNode[] {
  return parseSafeMarkdownDoc(input).blocks
}
