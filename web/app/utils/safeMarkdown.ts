import { safeExternalUrl } from '../composables/useFormat'

export const MAX_MARKDOWN_CHARS = 32_768
export const MAX_BLOCKS = 200
export const MAX_LIST_ITEMS = 200
export const MAX_INLINE_TOKENS = 800
const MAX_INLINE_DEPTH = 8
const MAX_LIST_DEPTH = 4

export type InlineToken =
  | { kind: 'text'; text: string }
  | { kind: 'code'; text: string }
  | { kind: 'strong'; children: InlineToken[] }
  | { kind: 'em'; children: InlineToken[] }
  | { kind: 'link'; label: string; href: string; children?: InlineToken[] }
  | { kind: 'br' }

export interface ListItem {
  checked: boolean | null
  tokens: InlineToken[]
  children?: ListBlock[]
}

export interface ListBlock {
  kind: 'list'
  ordered: boolean
  start: number
  items: ListItem[]
}

export type BlockNode =
  | { kind: 'heading'; level: 1 | 2 | 3 | 4 | 5 | 6; tokens: InlineToken[] }
  | { kind: 'paragraph'; tokens: InlineToken[] }
  | { kind: 'code'; lang: string; text: string }
  | ListBlock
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
  labelStart: number
  labelEnd: number
  href: string
  end: number
  isBadge: boolean
}

interface LinkDest {
  hrefStart: number
  hrefEnd: number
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
  nextNonWs: Int32Array
  nextDoubleQuote: Int32Array
  nextSingleQuote: Int32Array
  closerRunEnd: Int32Array
  starRunEnd: Int32Array
  nextCloser1: Int32Array
  nextCloser2: Int32Array
  nextStar: Int32Array
  nextUnderscoreClose: Int32Array
  inLinkDest: Uint8Array
}

interface ListLineMatch {
  ordered: boolean
  start: number
  indent: number
  contentIndent: number
  content: string
}

interface ListStackFrame {
  block: ListBlock
  baseIndent: number
  lastItem: ListItem | null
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

/**
 * Bracket/paren matching in a single left-to-right pass, O(n) total.
 *
 * Keeps the standard two-stack sweep so invalid `](...)` never swallows nested
 * or later links. Only when a quote is verified in O(1) to be the opening quote
 * of a complete quoted link title ending right before `)` does the scan jump
 * straight to its matching closing quote, hiding unbalanced parens inside the
 * title while staying strictly linear.
 */
function buildBracketMaps(
  src: string,
  inCode: Uint8Array,
  nextWs: Int32Array,
  nextNonWs: Int32Array,
  nextDoubleQuote: Int32Array,
  nextSingleQuote: Int32Array,
): { matchingBracket: Int32Array; matchingParen: Int32Array } {
  const n = src.length
  const matchingBracket = new Int32Array(n).fill(-1)
  const matchingParen = new Int32Array(n).fill(-1)
  const bracketStack: number[] = []
  const parenStack: number[] = []

  for (let k = 0; k < n; k++) {
    if (inCode[k]) continue
    const code = src.charCodeAt(k)

    if ((code === 34 || code === 39) && parenStack.length > 0) {
      const table = code === 34 ? nextDoubleQuote : nextSingleQuote
      if (table[k] === k) {
        const p = parenStack[parenStack.length - 1]!
        if (
          p > 0
          && !inCode[p - 1]
          && src.charCodeAt(p - 1) === 93
          && k === nextNonWs[nextWs[nextNonWs[p + 1]!]!]!
        ) {
          const close = table[k + 1]!
          if (close >= 0) {
            const afterClose = nextNonWs[close + 1]!
            if (afterClose < n && src.charCodeAt(afterClose) === 41) {
              k = close
              continue
            }
          }
        }
      }
    }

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

  return { matchingBracket, matchingParen }
}

/**
 * Visual indent of the leading whitespace run: spaces advance one column and
 * tabs advance to the next 4-column tab stop. Returns the column count and the
 * string index just past the whitespace.
 */
function leadingVisualIndent(line: string): { indent: number; index: number } {
  let indent = 0
  let index = 0
  while (index < line.length) {
    const c = line.charCodeAt(index)
    if (c === 32) indent++
    else if (c === 9) indent += 4 - (indent % 4)
    else break
    index++
  }
  return { indent, index }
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

  // Pass 2a: whitespace and unescaped quote lookup tables in O(n), before bracket matching
  // so title-aware paren matching can confirm complete quoted titles in O(1).
  const nextWs = new Int32Array(n + 1).fill(n)
  const nextNonWs = new Int32Array(n + 1).fill(n)
  for (let k = n - 1; k >= 0; k--) {
    const c = src.charCodeAt(k)
    nextWs[k] = isHws(c) ? k : nextWs[k + 1]!
    nextNonWs[k] = isHws(c) ? nextNonWs[k + 1]! : k
  }

  const quoteEscaped = new Uint8Array(n)
  let backslashRun = 0
  for (let k = 0; k < n; k++) {
    const c = src.charCodeAt(k)
    if (c === 92) {
      backslashRun++
      continue
    }
    const escaped = backslashRun % 2 === 1
    backslashRun = 0
    if (c === 34 || c === 39) quoteEscaped[k] = escaped ? 1 : 0
  }

  const nextDoubleQuote = new Int32Array(n + 1).fill(-1)
  const nextSingleQuote = new Int32Array(n + 1).fill(-1)
  for (let k = n - 1; k >= 0; k--) {
    const c = src.charCodeAt(k)
    let dq = nextDoubleQuote[k + 1]!
    let sq = nextSingleQuote[k + 1]!
    if (inCode[k] !== 1 && quoteEscaped[k] === 0) {
      if (c === 34) dq = k
      if (c === 39) sq = k
    }
    nextDoubleQuote[k] = dq
    nextSingleQuote[k] = sq
  }

  // Pass 2b: brackets + title-aware paren matching, one O(n) left-to-right pass.
  const { matchingBracket, matchingParen } = buildBracketMaps(
    src,
    inCode,
    nextWs,
    nextNonWs,
    nextDoubleQuote,
    nextSingleQuote,
  )

  const inLinkDest = new Uint8Array(n)
  const closerRunEnd = new Int32Array(n)
  const starRunEnd = new Int32Array(n)
  const nextCloser1 = new Int32Array(n + 1).fill(-1)
  const nextCloser2 = new Int32Array(n + 1).fill(-1)
  const nextStar = new Int32Array(n + 1).fill(-1)
  const isUnderscoreCloser = new Uint8Array(n)
  const nextUnderscoreClose = new Int32Array(n + 1).fill(-1)

  const ctx: InlineCtx = {
    src,
    n,
    budget,
    inCode,
    codeClose,
    matchingBracket,
    matchingParen,
    nextWs,
    nextNonWs,
    nextDoubleQuote,
    nextSingleQuote,
    closerRunEnd,
    starRunEnd,
    nextCloser1,
    nextCloser2,
    nextStar,
    nextUnderscoreClose,
    inLinkDest,
  }

  // Pass 2c: link destination mask; each candidate validated in O(1) via the tables above.
  const destDelta = new Int32Array(n + 1)
  for (let k = 0; k < n; k++) {
    const cb = matchingBracket[k]!
    if (cb < 0) continue
    const openParen = cb + 1
    if (openParen >= n || inCode[openParen] || src.charCodeAt(openParen) !== 40) continue
    const cp = matchingParen[openParen]!
    if (cp < 0) continue
    if (parseLinkDest(ctx, openParen, n) !== null) {
      destDelta[openParen]! += 1
      destDelta[cp + 1]! -= 1
    }
  }
  for (let k = 0, open = 0; k < n; k++) {
    open += destDelta[k]!
    if (open > 0) inLinkDest[k] = 1
  }

  // Pass 3: star closer runs and underscore closers in O(n).
  const isOddStarCloser = new Uint8Array(n)
  for (let i = 0; i < n;) {
    if (inCode[i] || inLinkDest[i]) {
      i++
      continue
    }
    const code = src.charCodeAt(i)
    if (code === 42) {
      let end = i + 1
      while (end < n && !inCode[end] && !inLinkDest[end] && src.charCodeAt(end) === 42) end++
      for (let p = i; p < end; p++) starRunEnd[p] = end
      if (i > 0 && !isHws(src.charCodeAt(i - 1))) {
        if ((end - i) % 2 === 1) isOddStarCloser[i] = 1
        for (let p = i; p < end; p++) closerRunEnd[p] = end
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
  for (let k = n - 1; k >= 0; k--) {
    nextCloser1[k] = isOddStarCloser[k] ? k : nextCloser1[k + 1]!
    nextCloser2[k] = closerRunEnd[k]! - k >= 2 ? k : nextCloser2[k + 1]!
    nextStar[k] = !inCode[k] && !inLinkDest[k] && src.charCodeAt(k) === 42 ? k : nextStar[k + 1]!
    nextUnderscoreClose[k] = isUnderscoreCloser[k] ? k : nextUnderscoreClose[k + 1]!
  }

  return ctx
}

/**
 * Validates `(dest ["title"])` inside (openParen, cp) via table lookups. The
 * leading/trailing trim loops each scan at most the paren content, so the work
 * is amortized linear across the document's non-overlapping link destinations,
 * not O(1) per call standalone.
 * Returns the href range (title stripped). A whitespace-separated title must be
 * quoted and span exactly to the trimmed end of the paren content.
 */
function parseLinkDest(ctx: InlineCtx, openParen: number, end: number): LinkDest | null {
  const { src } = ctx
  const cp = ctx.matchingParen[openParen]!
  if (cp < 0 || cp >= end) return null
  let hs = openParen + 1
  let he = cp
  while (hs < he && isHws(src.charCodeAt(hs))) hs++
  while (he > hs && isHws(src.charCodeAt(he - 1))) he--

  const ws = ctx.nextWs[hs]!
  if (ws >= he) {
    // No whitespace: the whole trimmed content is the destination, maybe <...>-wrapped.
    if (hs < he && src.charCodeAt(hs) === 60 && src.charCodeAt(he - 1) === 62) {
      return { hrefStart: hs + 1, hrefEnd: he - 1 }
    }
    return { hrefStart: hs, hrefEnd: he }
  }

  // Whitespace present: url, then an optional quoted title.
  let urlStart = hs
  let urlEnd = ws
  if (src.charCodeAt(hs) === 60) {
    // <url> "title": the '>' must sit immediately before the first whitespace.
    if (src.charCodeAt(ws - 1) !== 62) return null
    urlStart = hs + 1
    urlEnd = ws - 1
    if (urlEnd < urlStart) return null
  }

  // The first non-whitespace after the url must open the title quote.
  const q = ctx.nextNonWs[ws + 1]!
  if (q >= he) return null
  const qc = src.charCodeAt(q)
  const quote = qc === 34 ? 34 : qc === 39 ? 39 : 0
  if (quote === 0) return null
  if (src.charCodeAt(he - 1) !== quote) return null
  const table = quote === 34 ? ctx.nextDoubleQuote : ctx.nextSingleQuote
  // The closing quote must be the first unescaped quote of that kind after the opener,
  // landing exactly on the trimmed end of the paren content.
  if (table[q + 1] !== he - 1) return null
  return { hrefStart: urlStart, hrefEnd: urlEnd }
}

function parseLinkAt(ctx: InlineCtx, openBracket: number, end: number): LinkLike | null {
  const cb = ctx.matchingBracket[openBracket]!
  if (cb < 0 || cb + 1 >= end || ctx.inCode[cb + 1] || ctx.src.charCodeAt(cb + 1) !== 40) return null
  const openParen = cb + 1
  const cp = ctx.matchingParen[openParen]!
  if (cp < 0 || cp >= end) return null

  const dest = parseLinkDest(ctx, openParen, end)
  if (dest === null) return null

  let label = ctx.src.slice(openBracket + 1, cb)
  let isBadge = false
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
      isBadge = true
    }
  }

  return {
    label,
    labelStart: openBracket + 1,
    labelEnd: cb,
    href: ctx.src.slice(dest.hrefStart, dest.hrefEnd),
    end: cp + 1,
    isBadge,
  }
}

/**
 * Finds the closer for an emphasis opener of `olen` stars. The opener consumes
 * the LAST `olen` stars of the range-truncated closing run, so nested (inner)
 * emphasis keeps the leftmost stars: *a **b*** -> em closes on the final star,
 * the inner strong closes on the first two; **a *b*** -> the inverse.
 */
function findStarCloser(ctx: InlineCtx, from: number, olen: number, end: number): number {
  if (from > ctx.n) return -1
  const table = olen === 2 ? ctx.nextCloser2 : ctx.nextCloser1
  const p = table[from]!
  if (p < 0 || p + olen > end) return -1
  const avail = Math.min(ctx.closerRunEnd[p]!, end) - p
  if (avail < olen) return -1
  return p + avail - olen
}

function parseInlineRange(ctx: InlineCtx, start: number, end: number, depth: number, inLink: boolean): InlineToken[] {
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

    // ![alt](url) never emits an image element: a link at top level, plain
    // text "[Image: alt]" inside a link.
    if (code === 33 && nextCode === 91) {
      const image = parseLinkAt(ctx, i + 1, end)
      if (image !== null) {
        if (!flush()) return out
        const alt = image.label.trim()
        const label = '[Image: ' + (alt.length > 0 ? alt : 'image') + ']'
        if (inLink) {
          if (!addToken(out, { kind: 'text', text: label }, budget)) return out
        } else {
          const href = safeExternalUrl(image.href)
          if (href !== null) {
            if (!addToken(out, { kind: 'link', label, href }, budget)) return out
          } else if (!addToken(out, { kind: 'text', text: label }, budget)) {
            return out
          }
        }
        i = image.end
        continue
      }
      buf += ch
      i++
      continue
    }

    // [label](url "title") and badge links [![alt](img)](target).
    if (code === 91) {
      const link = parseLinkAt(ctx, i, end)
      if (link !== null) {
        if (!flush()) return out
        const href = safeExternalUrl(link.href)
        if (href !== null && !inLink) {
          // Reserve the parent slot before recursing into the label, like strong/em.
          if (budget.inline >= MAX_INLINE_TOKENS) {
            budget.truncated = true
            return out
          }
          budget.inline++
          let children: InlineToken[] = []
          if (depth < MAX_INLINE_DEPTH && !link.isBadge) {
            children = parseInlineRange(ctx, link.labelStart, link.labelEnd, depth + 1, true)
          }
          out.push({ kind: 'link', label: link.label, href, children })
        } else {
          // Inside a link, or an unsafe URL: no anchor, keep the label content.
          // Pass the current inLink through so a safe inner link inside an
          // unsafe outer link still renders, while a valid outer <a> (where
          // inLink is true) still forbids nested anchors.
          let children: InlineToken[] = []
          if (depth < MAX_INLINE_DEPTH && !link.isBadge) {
            children = parseInlineRange(ctx, link.labelStart, link.labelEnd, depth + 1, inLink)
          }
          if (children.length > 0) {
            for (const t of children) out.push(t)
          } else if (link.label.length > 0) {
            if (!addToken(out, { kind: 'text', text: link.label }, budget)) return out
          }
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
      // ***x**: a contiguous run of 3+ stars is ambiguous. When an inner strong
      // closes before a separate outer em closer with no intervening star, open
      // <em> first and let the inner **...** parse cleanly inside it.
      if (code === 42 && nextCode === 42 && i + 2 < end) {
        const runEnd = Math.min(ctx.starRunEnd[i]! || i + 2, end)
        if (runEnd - i >= 3 && runEnd < end && !isHws(src.charCodeAt(runEnd))) {
          const c2 = findStarCloser(ctx, runEnd, 2, end)
          const c1 = findStarCloser(ctx, runEnd, 1, end)
          if (
            c2 >= 0
            && c1 >= 0
            && c2 < c1
            && ctx.closerRunEnd[c2] !== ctx.closerRunEnd[c1]
            && ctx.nextStar[Math.min(ctx.closerRunEnd[c2]!, end)] === c1
          ) {
            if (!flush()) return out
            if (budget.inline >= MAX_INLINE_TOKENS) {
              budget.truncated = true
              return out
            }
            budget.inline++
            const children = parseInlineRange(ctx, i + 1, c1, depth + 1, inLink)
            out.push({ kind: 'em', children })
            i = c1 + 1
            continue
          }
        }
      }

      // **strong**
      if (code === 42 && nextCode === 42 && i + 2 < end && !isHws(src.charCodeAt(i + 2))) {
        // Start searching after the full contiguous star run so intraword runs
        // like a****b, ghp_**** or x******** never match themselves and drop stars.
        const runEnd = Math.min(ctx.starRunEnd[i]! || i + 2, end)
        const close = findStarCloser(ctx, runEnd, 2, end)
        if (close > i + 2 && close + 2 <= end) {
          if (!flush()) return out
          if (budget.inline >= MAX_INLINE_TOKENS) {
            budget.truncated = true
            return out
          }
          // Reserve parent slot before recursing so the parent node is never dropped.
          budget.inline++
          const children = parseInlineRange(ctx, i + 2, close, depth + 1, inLink)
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
        // Same rule as **strong**: search after the opener star so empty <em>
        // never deletes stars from intraword runs.
        const close = findStarCloser(ctx, i + 2, 1, end)
        if (close > i + 1 && close < end) {
          if (!flush()) return out
          if (budget.inline >= MAX_INLINE_TOKENS) {
            budget.truncated = true
            return out
          }
          budget.inline++
          const children = parseInlineRange(ctx, i + 1, close, depth + 1, inLink)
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
          const children = parseInlineRange(ctx, i + 1, close, depth + 1, inLink)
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
  return parseInlineRange(ctx, 0, src.length, 0, false)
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

/**
 * Matches a ul/ol/task marker at any indent, reporting the marker indent and
 * the content indent (column where the item text starts). HR lines are excluded.
 */
function matchListLine(line: string): ListLineMatch | null {
  if (isHr(line)) return null
  const lead = leadingVisualIndent(line)
  const indent = lead.indent
  const pos = lead.index
  if (pos >= line.length) return null
  const c = line.charCodeAt(pos)
  let ordered = false
  let start = 1
  let markerEnd = pos
  if (c === 45 || c === 42 || c === 43) {
    if (pos + 1 >= line.length || !isHws(line.charCodeAt(pos + 1))) return null
    markerEnd = pos + 1
  } else if (isDigit(c)) {
    let dEnd = pos
    while (dEnd < line.length && isDigit(line.charCodeAt(dEnd)) && dEnd - pos <= 9) dEnd++
    const digits = dEnd - pos
    if (digits === 0 || digits > 9) return null
    if (dEnd + 1 >= line.length || line.charCodeAt(dEnd) !== 46 || !isHws(line.charCodeAt(dEnd + 1))) return null
    ordered = true
    start = Number(line.slice(pos, dEnd))
    markerEnd = dEnd + 1
  } else {
    return null
  }
  let contentStart = markerEnd
  while (contentStart < line.length && isHws(line.charCodeAt(contentStart))) contentStart++
  const content = trimAsciiEnd(line.slice(contentStart))
  return { ordered, start, indent, contentIndent: contentStart, content }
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

function isTopLevelListLine(line: string): boolean {
  const m = matchListLine(line)
  return m !== null && m.indent < 4
}

function startsBlock(line: string): boolean {
  return (
    matchFence(line) !== null
    || matchHeading(line) !== null
    || isHr(line)
    || matchQuote(line) !== null
    || isTopLevelListLine(line)
  )
}

function addListItem(frame: ListStackFrame, m: ListLineMatch, budget: Budget): void {
  let content = m.content
  let checked: boolean | null = null
  if (!m.ordered) {
    const task = matchTask(content)
    if (task !== null) {
      checked = task.checked
      content = task.content
    }
  }
  const tokens = parseInline(content, budget)
  const item: ListItem = { checked, tokens }
  frame.block.items.push(item)
  frame.lastItem = item
  budget.listItems++
}

/**
 * Stack-based list parser. Each line is inspected once. A marker indented at
 * least baseIndent + 2 opens a nested sublist; baseIndent + 1 (or exactly
 * baseIndent) stays a sibling item at the current level. Deeper-than-cap items
 * attach at the capped depth instead of recursing. Excess lines past the
 * item/inline caps are consumed (never left unconsumed) so parsing cannot hang.
 */
function parseListBlock(lines: string[], startIdx: number, budget: Budget): { block: ListBlock; next: number } | null {
  const stack: ListStackFrame[] = []
  let rootBlock: ListBlock | null = null
  let j = startIdx
  while (j < lines.length) {
    const line = lines[j] ?? ''
    const m = matchListLine(line)
    if (m === null) break

    if (rootBlock === null) {
      // Top-level rule: 4+ spaces of indent stays a paragraph, not a list.
      if (m.indent >= 4) break
      rootBlock = { kind: 'list', ordered: m.ordered, start: m.start, items: [] }
      stack.push({ block: rootBlock, baseIndent: m.indent, lastItem: null })
      if (budget.listItems >= MAX_LIST_ITEMS || budget.inline >= MAX_INLINE_TOKENS) {
        budget.truncated = true
        j++
        continue
      }
      addListItem(stack[stack.length - 1]!, m, budget)
      j++
      continue
    }

    while (stack.length > 0 && m.indent < stack[stack.length - 1]!.baseIndent) stack.pop()
    if (stack.length === 0) break
    const top = stack[stack.length - 1]!

    // Same type at the current level (one space of misalignment allowed).
    if ((m.indent === top.baseIndent || m.indent === top.baseIndent + 1) && m.ordered === top.block.ordered) {
      if (budget.listItems >= MAX_LIST_ITEMS || budget.inline >= MAX_INLINE_TOKENS) {
        budget.truncated = true
        j++
        continue
      }
      addListItem(top, m, budget)
      j++
      continue
    }

    if (stack.length > 1 && (m.indent === top.baseIndent || m.indent === top.baseIndent + 1) && m.ordered !== top.block.ordered) {
      // Sibling list of the opposite type at the same nested indent: attach a
      // second sublist to the parent item instead of appending to this list.
      const parent = stack[stack.length - 2]!
      if (parent.lastItem === null) break
      if (budget.listItems >= MAX_LIST_ITEMS || budget.inline >= MAX_INLINE_TOKENS) {
        budget.truncated = true
        j++
        continue
      }
      stack.pop()
      const siblingBlock: ListBlock = { kind: 'list', ordered: m.ordered, start: m.start, items: [] }
      if (parent.lastItem.children === undefined) parent.lastItem.children = []
      parent.lastItem.children.push(siblingBlock)
      stack.push({ block: siblingBlock, baseIndent: m.indent, lastItem: null })
      addListItem(stack[stack.length - 1]!, m, budget)
      j++
      continue
    }

    if (m.indent >= top.baseIndent + 2 && top.lastItem !== null) {
      if (stack.length >= MAX_LIST_DEPTH) {
        // Deeper than the cap: attach at the current depth instead of recursing.
        if (budget.listItems >= MAX_LIST_ITEMS || budget.inline >= MAX_INLINE_TOKENS) {
          budget.truncated = true
          j++
          continue
        }
        addListItem(top, m, budget)
        j++
        continue
      }
      if (budget.listItems >= MAX_LIST_ITEMS || budget.inline >= MAX_INLINE_TOKENS) {
        budget.truncated = true
        j++
        continue
      }
      const childBlock: ListBlock = { kind: 'list', ordered: m.ordered, start: m.start, items: [] }
      if (top.lastItem.children === undefined) top.lastItem.children = []
      top.lastItem.children.push(childBlock)
      stack.push({ block: childBlock, baseIndent: m.indent, lastItem: null })
      addListItem(stack[stack.length - 1]!, m, budget)
      j++
      continue
    }

    break
  }
  if (rootBlock === null) return null
  return { block: rootBlock, next: j }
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

    const listResult = parseListBlock(lines, i, budget)
    if (listResult !== null) {
      // Always consume the list's lines, but never emit an empty <ul>/<ol> or
      // burn a block slot when the list hit the cap before its first item.
      i = listResult.next
      if (listResult.block.items.length > 0) {
        blocks.push(listResult.block)
        budget.blocks++
      }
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
