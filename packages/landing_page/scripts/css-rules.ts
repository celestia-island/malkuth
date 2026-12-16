#!/usr/bin/env node
// Minimal brace-aware CSS walker shared by publish.ts (spinner extraction).
// Deliberately tiny: the landing page only ever needs to pull a handful of
// compiled rules out of the stylesheet vite just emitted, so this is not a
// general CSS parser.

/** One leaf rule: its selector prelude, its body, and the enclosing at-rules. */
export interface CssRule {
  selector: string
  body: string
  atRules: string[]
}

/** Strip /* *\/ comments without touching string literals. */
export function stripComments(css: string): string {
  let out = ''
  let i = 0
  let quote: string | null = null
  while (i < css.length) {
    const c = css[i]
    if (quote) {
      out += c
      if (c === '\\') out += css[++i] ?? ''
      else if (c === quote) quote = null
      i++
      continue
    }
    if (c === '"' || c === "'") {
      quote = c
      out += c
      i++
      continue
    }
    if (c === '/' && css[i + 1] === '*') {
      const end = css.indexOf('*/', i + 2)
      i = end === -1 ? css.length : end + 2
      out += ' '
      continue
    }
    out += c
    i++
  }
  return out
}

/**
 * Yield every leaf rule as `{ selector, body, atRules }`, where `atRules`
 * carries the enclosing `@media`/`@supports` preludes (outermost first).
 */
export function* walkRules(
  css: string,
  offset = 0,
  atRules: string[] = [],
): Generator<CssRule, void, unknown> {
  let i = offset
  const len = css.length
  while (i < len) {
    let prelude = ''
    let quote: string | null = null
    while (i < len) {
      const c = css[i]
      if (quote) {
        prelude += c
        if (c === '\\') prelude += css[++i] ?? ''
        else if (c === quote) quote = null
        i++
        continue
      }
      if (c === '"' || c === "'") {
        quote = c
        prelude += c
        i++
        continue
      }
      if (c === '{' || c === '}' || c === ';') break
      prelude += c
      i++
    }
    const term = css[i]
    if (term === '}') {
      i++
      return
    }
    if (term === ';') {
      i++
      continue
    }
    if (term !== '{') return

    let depth = 1
    let j = i + 1
    quote = null
    while (j < len && depth > 0) {
      const c = css[j]
      if (quote) {
        if (c === '\\') j++
        else if (c === quote) quote = null
      } else if (c === '"' || c === "'") quote = c
      else if (c === '{') depth++
      else if (c === '}') depth--
      j++
    }
    const body = css.slice(i + 1, j - 1)
    const sel = prelude.trim()
    if (sel.startsWith('@')) {
      yield* walkRules(css, i + 1, [...atRules, sel])
    } else {
      yield { selector: sel, body, atRules }
    }
    i = j
  }
}

/**
 * The compiled rules a static page needs to render hikari's spinner:
 * every `.hk-spinner*` rule plus the rotation keyframes. Values are taken
 * verbatim from the stylesheet the SPA ships, so the 503 page cannot drift
 * from the component.
 */
/** Extract one at-rule block verbatim (`@keyframes …{…}`), braces balanced. */
function atRuleBlock(css: string, prelude: string): string | null {
  const at = css.indexOf(prelude)
  if (at === -1) return null
  const open = css.indexOf('{', at)
  if (open === -1) return null
  let depth = 0
  for (let i = open; i < css.length; i++) {
    if (css[i] === '{') depth++
    else if (css[i] === '}') {
      depth--
      if (depth === 0) return css.slice(at, i + 1)
    }
  }
  return null
}

export function extractSpinnerCss(css: string): string {
  const flat = stripComments(css)
  const parts: string[] = []
  for (const rule of walkRules(flat)) {
    const text = `${rule.selector.trim()}{${rule.body.trim()}}`
    const wrapped = rule.atRules.reduceRight(
      (inner, at) => `${at.trim()}{${inner}}`,
      text,
    )
    if (rule.selector.includes('.hk-spinner')) parts.push(wrapped)
  }
  // Keyframes are at-rules with a block: the leaf walker descends into them
  // (`to{…}`), so they have to be lifted out verbatim.
  const keyframes = atRuleBlock(flat, '@keyframes hk-spinner-rotate')
  if (!keyframes) {
    throw new Error('no @keyframes hk-spinner-rotate in the compiled CSS — the 503 page would render a frozen arc')
  }
  parts.push(keyframes)
  if (!parts.length) throw new Error('no .hk-spinner rules found in the compiled CSS')
  return parts.join('')
}

/**
 * The compiled rules the 503 restart page renders its card with: the page
 * shell (`mk-page`/`mk-card`/`mk-head`/…), the hikari components it places
 * inside it (card, logo, badge, button), the motion rules those two carry and
 * the custom properties they read — verbatim from the stylesheet the door
 * itself ships. The page is a byte proxy's one self-contained HTTP reply, so
 * it cannot load assets; slicing the rules out at build time is what keeps its
 * look identical to the door without hand-copying declarations.
 *
 * `colorTokens` is the set of theme custom-property names the scheme snapshot
 * supplies at render time (`--color-*`); those are the one family this slice
 * deliberately leaves out, because the snapshot already paints both schemes.
 */
const RESTART_CLASSES = [
  'mk-page',
  'mk-card',
  'mk-head',
  'mk-logo',
  'mk-title',
  'mk-tagline',
  'mk-status',
  'mk-retry',
  'mk-countdown',
  'mk-actions',
  'mk-footer',
  'mk-version',
  'hk-card',
  'hk-card-body',
  'hk-logo',
  'hk-logo-img',
  'hk-badge',
  'hk-badge-warning',
  'hk-btn',
  'hk-btn-sm',
  'hk-btn-primary',
  'hk-btn-label',
]

/** Motion rules the kept selectors reference by name. */
const RESTART_KEYFRAMES = ['mk-window-in', 'hk-badge-dot-pulse']

/**
 * Anything the page cannot render without: a rename upstream must fail the
 * build here instead of shipping a card that has lost a piece.
 */
const RESTART_REQUIRED = [
  '.mk-page',
  '.mk-card',
  '.mk-head',
  '.mk-title',
  '.mk-status',
  '.mk-retry',
  '.mk-countdown',
  '.mk-actions',
  '.mk-footer',
  '.hk-card',
  '.hk-card-body',
  '.hk-badge',
  '.hk-badge-warning',
  '.hk-btn',
  '.hk-btn-primary',
]

const selectorClasses = (selector: string): string[] =>
  [...selector.matchAll(/\.([A-Za-z0-9_-]+)/g)].map((match) => match[1])

export function extractRestartCss(css: string, colorTokens: Iterable<string>): string {
  const flat = stripComments(css)
  const colors = new Set<string>(colorTokens)
  const allowed = new Set<string>(RESTART_CLASSES)
  const rules = [...walkRules(flat)]

  // A rule belongs to the page when every class its selectors name is one the
  // page places; that admits the component's own variants and pseudo states
  // without admitting a single rule of an unrelated component.
  const kept = rules.filter((rule) => {
    const classes = selectorClasses(rule.selector)
    return classes.length > 0 && classes.every((name) => allowed.has(name))
  })
  if (!kept.length) throw new Error('no restart-page rules found in the compiled CSS')
  const selectors = kept.map((rule) => rule.selector.trim())
  for (const required of RESTART_REQUIRED) {
    if (!selectors.some((selector) => selector.split(',').some((one) => one.trim() === required))) {
      throw new Error(
        `the compiled CSS has no \`${required}\` rule any more — update RESTART_CLASSES/` +
          'RESTART_REQUIRED in scripts/css-rules.ts and the 503 page markup together',
      )
    }
  }

  // Group by enclosing at-rules so `@media` survives as one block instead of
  // one wrapper per rule. Map preserves the stylesheet's order.
  const groups = new Map<string, { atRules: string[]; rules: string[] }>()
  for (const rule of kept) {
    const key = rule.atRules.join('&&')
    if (!groups.has(key)) groups.set(key, { atRules: rule.atRules, rules: [] })
    groups.get(key)!.rules.push(`${rule.selector.trim()}{${rule.body.trim()}}`)
  }
  let out = ''
  for (const group of groups.values()) {
    out += group.atRules.reduceRight(
      (inner, at) => `${at.trim()}{${inner}}`,
      group.rules.join(''),
    )
  }
  for (const name of RESTART_KEYFRAMES) {
    const block = atRuleBlock(flat, `@keyframes ${name}`)
    if (!block) throw new Error(`no @keyframes ${name} in the compiled CSS`)
    out += block
  }

  // Custom properties: the page has no hikari base sheet, so the design scale
  // the kept rules read has to come along. Only lookups *without* an inline
  // fallback are required; a name counts as satisfied when a kept rule sets it
  // on the same element chain (component hooks like `--hk-badge-text`), when
  // the theme snapshot paints it (colours), or when it resolves out of the
  // sheet's `:root` scale — transitively, since those values read each other.
  //
  // `var(--x, …)` lookups are deliberately NOT resolved here: the fallback is
  // the component's own default for an override hook, and pulling a value in
  // would silently freeze that default at build time. The consequence is that
  // such a name may be declared nowhere and still pass — if a future design
  // token is only ever read that way, it will fall to the browser default
  // rather than fail the build, so give load-bearing tokens no fallback.
  const local = new Set<string>()
  for (const rule of kept) {
    for (const decl of rule.body.split(';')) {
      const colon = decl.indexOf(':')
      if (colon > 0 && decl.slice(0, colon).trim().startsWith('--')) {
        local.add(decl.slice(0, colon).trim())
      }
    }
  }
  const root = new Map<string, string>()
  for (const rule of rules) {
    if (rule.selector.trim() !== ':root') continue
    for (const decl of rule.body.split(';')) {
      const colon = decl.indexOf(':')
      if (colon > 0) root.set(decl.slice(0, colon).trim(), decl.slice(colon + 1).trim())
    }
  }
  const resolveVars = (text: string): string[] => {
    const names: string[] = []
    const re = /var\(\s*(--[A-Za-z0-9_-]+)(\s*[,)])/g
    let match: RegExpExecArray | null
    while ((match = re.exec(text))) {
      // `var(--x)` has no fallback, so the page needs a value; `var(--x, …)`
      // carries its own.
      if (match[2].trim() === ')') names.push(match[1])
    }
    return names
  }
  const scale = new Map<string, string>()
  const queue = resolveVars(out)
  const missing: string[] = []
  while (queue.length) {
    const name = queue.pop()!
    if (scale.has(name) || colors.has(name) || local.has(name)) continue
    const value = root.get(name)
    if (value === undefined) {
      missing.push(name)
      continue
    }
    scale.set(name, value)
    queue.push(...resolveVars(value))
  }
  if (missing.length) {
    const unique = [...new Set(missing)].sort()
    throw new Error(
      `the restart page needs custom properties the stylesheet cannot supply: ${unique.join(', ')}`,
    )
  }
  // Sorted so the artifact is byte-stable between builds of the same inputs
  // (custom properties resolve at use time, so declaration order is free).
  const scaleBlock = `:root{${[...scale.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([name, value]) => `${name}:${value}`)
    .join(';')}}`
  return scaleBlock + out
}

/** `:root{...}` for one custom-property map. */
export function rootBlock(decls: Record<string, string>): string {
  const body = Object.entries(decls)
    .map(([name, value]) => `${name}:${value}`)
    .join(';')
  return `:root{${body}}`
}
