// Repo-level pins for the workspace rule that source trees carry no `.mjs`
// (AGENTS「工具脚本」, 2026-12-16): `.mjs` is never a source file, `.js` only a
// build output. Node runs the landing-page build scripts as TypeScript
// directly (type stripping), so this package has no compiler step and this
// file is the only place a stray module-script can be stopped.
//
// `just test-js` runs this file through `scripts/run_tests.py`, which names it
// explicitly and holds the TAP `# pass` count to the number of tests below.
//
// MUT:no-mjs-sources — planting a tracked `*.mjs` / `*.cjs` / `*.js` outside
// the allowlist below fails the first test; removing it and re-running passes.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

/** The repository root (this file lives in `packages/landing_page/scripts/`). */
const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../../..')

/** The landing-page package root. */
const appRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')

/**
 * Module-script sources still allowed in the tree. Empty on purpose: the
 * allowlist is explicit so a new file has to be argued for here instead of
 * slipping in as a green build.
 */
const ALLOWED: readonly string[] = []

/**
 * The one pathspec the pin scans with. Every control below passes THIS array
 * into `gitPaths`, so a typo here (`*.cjs` -> `*.cjsx`) reds the `.cjs`
 * control below (MUT:no-mjs-sources-cjs). Do not write a second pathspec
 * literal anywhere in this file.
 */
const MODULE_SCRIPT_PATHS = [
  '--cached',
  '--others',
  '--exclude-standard',
  '--',
  '*.mjs',
  '*.cjs',
  '*.js',
]

function git(args: readonly string[], allowNoMatch = false): string {
  try {
    return execFileSync('git', args, { cwd: repoRoot, encoding: 'utf8' })
  } catch (error) {
    const failure = error as { status?: number; stdout?: string | Buffer }
    if (allowNoMatch && failure.status === 1) return String(failure.stdout ?? '')
    throw error
  }
}

/**
 * Repo-relative paths out of one `git ls-files` invocation.
 *
 * `--cached` is the index, which is what a commit carries; `--others
 * --exclude-standard` adds files that exist on disk but are not tracked yet, so
 * an untracked file is caught before it is committed.
 */
function gitPaths(args: readonly string[]): string[] {
  const out = git(['ls-files', '-z', ...args])
  return [...new Set(out.split('\u0000').filter((path) => path.length > 0))].sort()
}

/** Best-effort cleanup so the assertion failure stays the reported one. */
function quietGit(args: readonly string[]): void {
  try {
    execFileSync('git', args, { cwd: repoRoot, stdio: 'ignore' })
  } catch {
    // The assertion above already decided the test; this only folds the probe back.
  }
}

/** Scratch directory for probe files; removed again with the probe. */
const PROBE_DIR = 'packages/landing_page/scripts/.probe'

/** The DOM-type probe test 9 writes; a killed run can leave it behind. */
const DOM_PROBE = 'packages/landing_page/scripts/dom-probe.ts'

/**
 * Drop the scratch directory and any probe the index still carries.
 *
 * The probe path is deliberately NOT gitignored: the untracked-`.mjs` control
 * (MUT:no-mjs-sources-others) needs `--others --exclude-standard` to list it.
 * A killed run can leave a staged probe in the index with its file gone, so
 * the entry is dropped here too (MUT:probe-index-heal).
 */
function clearProbeDir(): void {
  rmSync(resolve(repoRoot, PROBE_DIR), { recursive: true, force: true })
  quietGit(['rm', '-r', '--cached', '--quiet', '--force', '--ignore-unmatch', '--', PROBE_DIR])
}

/** Remove a stale DOM probe so the next vue-tsc run is not red on it. */
function clearDomProbe(): void {
  rmSync(resolve(repoRoot, DOM_PROBE), { force: true })
}

// A killed run would otherwise leave `.probe/untracked.mjs` behind and the next
// run's first scan would see it (MUT:no-mjs-sources). Clear it at import time,
// before any test runs.
clearProbeDir()

// A killed run would also leave `scripts/dom-probe.ts` behind, and the next
// vue-tsc run would red on TS2304/TS2584 (MUT:dom-probe-self-heal). Clear it
// at import time, before any test runs.
clearDomProbe()

/**
 * Plant a probe file under the scratch directory inside the repo, run `fn`,
 * then remove it again — including on failure, so a red assertion cannot leave
 * a stray module-script behind for the next run.
 */
function withProbe(name: string, body: string, stage: boolean, fn: (rel: string) => void): void {
  clearProbeDir()
  const dir = resolve(repoRoot, PROBE_DIR)
  const rel = `${PROBE_DIR}/${name}`
  mkdirSync(dir, { recursive: true })
  writeFileSync(resolve(repoRoot, rel), body)
  try {
    if (stage) git(['add', '-N', '--', rel])
    fn(rel)
  } finally {
    if (stage) quietGit(['rm', '--cached', '--quiet', '--force', '--', rel])
    rmSync(dir, { recursive: true, force: true })
  }
}

test('no .mjs/.cjs/.js sources outside the explicit allowlist', () => {
  const found = gitPaths(MODULE_SCRIPT_PATHS)
  const unexpected = found.filter((path) => !ALLOWED.includes(path))
  assert.deepEqual(
    unexpected,
    [],
    'module-script sources are banned (AGENTS tool-script rule): retype them as ' +
      'TypeScript or Python, or add the path to ALLOWED with a reason',
  )
})

// MUT:no-mjs-sources-cjs — a staged `.cjs` outside ALLOWED must come back from
// the same pathspec the pin uses; changing `*.cjs` to a typo fails this test.
test('the pin pathspec lists a staged .cjs module script', () => {
  withProbe('staged.cjs', 'module.exports = {}\n', true, (rel) => {
    const found = gitPaths(MODULE_SCRIPT_PATHS)
    assert.ok(found.includes(rel), `the staged .cjs probe was not listed: ${JSON.stringify(found)}`)
  })
})

// MUT:no-mjs-sources-others — dropping `--others` from MODULE_SCRIPT_PATHS
// makes this untracked probe invisible and fails the assertion below.
test('the pin pathspec lists an untracked .mjs module script', () => {
  withProbe('untracked.mjs', 'export {}\n', false, (rel) => {
    const found = gitPaths(MODULE_SCRIPT_PATHS)
    assert.ok(found.includes(rel), `the untracked .mjs probe was not listed: ${JSON.stringify(found)}`)
  })
})

// MUT:no-js-sources — the `.js` half of the rule is scanned too; a staged
// handwritten `.js` must be listed here (and fails the first test if left).
test('the pin pathspec lists a staged .js source', () => {
  withProbe('handwritten.js', 'export {}\n', true, (rel) => {
    const found = gitPaths(MODULE_SCRIPT_PATHS)
    assert.ok(found.includes(rel), `the staged .js probe was not listed: ${JSON.stringify(found)}`)
  })
})

// MUT:no-mjs-referencers — reverting a package.json script to a retired
// module-script entry (a `.mjs` path under scripts/) fails this test.
test('package.json scripts name only .ts entries under scripts/, and they exist', () => {
  const pkg = JSON.parse(readFileSync(resolve(appRoot, 'package.json'), 'utf8')) as {
    scripts?: Record<string, string>
  }
  const entries = Object.values(pkg.scripts ?? {}).flatMap((command) =>
    [...command.matchAll(/\bscripts\/[A-Za-z0-9_./-]+\.(?:[cm]?js|ts)\b/g)].map((match) => match[0]),
  )
  assert.ok(entries.length >= 2, `no scripts/ entry found in package.json scripts: ${JSON.stringify(pkg.scripts)}`)
  for (const entry of entries) {
    assert.ok(entry.endsWith('.ts'), `package.json still points at a non-TypeScript script: ${entry}`)
    assert.ok(existsSync(resolve(appRoot, entry)), `package.json names a missing script: ${entry}`)
  }
})

/**
 * Where a tracked file may still mention `.mjs`, and exactly how many lines in
 * it do. The count is the line-precise half: a new mention inside an allowed
 * file changes the count and fails the test below, and a file that stopped
 * mentioning the extension fails it too.
 */
const MJS_MENTIONS: readonly { path: string; mentions: number; why: string }[] = [
  {
    path: 'packages/landing_page/scripts/no-mjs-sources.test.ts',
    mentions: 19,
    why: 'this pin names the extension it bans',
  },
  {
    path: 'packages/landing_page/scripts/publish.ts',
    mentions: 1,
    why: 'reads the vite-emitted SSR bundle .stage/ssr/prerender.mjs',
  },
  {
    path: 'packages/landing_page/src/ssr/prerender.ts',
    mentions: 1,
    why: 'doc comment naming the vite-emitted SSR bundle',
  },
  {
    path: 'packages/landing_page/vite.ssr.config.ts',
    mentions: 1,
    why: 'entryFileNames of the vite-emitted SSR bundle',
  },
]

/** The three basenames this conversion retired; none may come back. */
const RETIRED_BASENAMES = ['build', 'css-rules', 'publish'].map((stem) => `${stem}.mjs`)

function mjsMentions(): { path: string; line: number; text: string }[] {
  const out = git(['grep', '-n', '--', '\\.mjs'], true)
  return out
    .split('\n')
    .filter((row) => row.length > 0)
    .map((row) => {
      const match = /^([^:]+):(\d+):(.*)$/.exec(row)
      if (match === null) throw new Error(`unexpected git grep row: ${row}`)
      return { path: match[1], line: Number(match[2]), text: match[3] }
    })
}

// MUT:no-mjs-mentions — a tracked file that mentions `.mjs` outside the
// allowlist, changes an allowed file's mention count, or revives one of the
// retired basenames, fails this test.
test('tracked .mjs mentions are exactly the classified allowlist', () => {
  const hits = mjsMentions()
  const allowed = new Set(MJS_MENTIONS.map((entry) => entry.path))
  const unexplained = hits.filter((hit) => !allowed.has(hit.path))
  assert.deepEqual(
    unexplained,
    [],
    `tracked .mjs mentions outside the explicit allowlist: ${JSON.stringify(unexplained)}`,
  )
  for (const entry of MJS_MENTIONS) {
    const count = hits.filter((hit) => hit.path === entry.path).length
    assert.equal(
      count,
      entry.mentions,
      `${entry.path}: ${count} tracked .mjs mention(s), allowlist records ${entry.mentions}`,
    )
  }
  const revived = hits.filter((hit) => RETIRED_BASENAMES.some((name) => hit.text.includes(name)))
  assert.deepEqual(revived, [], `retired module-script basenames came back: ${JSON.stringify(revived)}`)
})

/** File list of one tsconfig program, via the repo's own vue-tsc binary. */
function listProjectFiles(project: string): string[] {
  const vueTsc = resolve(appRoot, 'node_modules/vue-tsc/bin/vue-tsc.js')
  assert.ok(existsSync(vueTsc), `vue-tsc is missing at ${vueTsc} — install the package deps first`)
  const out = execFileSync(process.execPath, [vueTsc, '--noEmit', '-p', project, '--listFiles'], {
    cwd: appRoot,
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  })
  return out
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
}

const normalisePath = (path: string): string => path.replaceAll('\\', '/')

// MUT:tsconfig-covers-scripts — removing `scripts/tsconfig.json` (or its
// `include`) drops the converted scripts from this program and fails the test.
test('the scripts tsconfig compiles the three converted scripts', () => {
  const listed = listProjectFiles('scripts/tsconfig.json').map(normalisePath)
  for (const name of ['build.ts', 'css-rules.ts', 'publish.ts']) {
    const want = normalisePath(resolve(appRoot, 'scripts', name))
    assert.ok(listed.includes(want), `${want} is not in the scripts TypeScript program`)
  }
})

// MUT:tsconfig-spa-excludes-scripts — re-adding `scripts/**/*.ts` to
// tsconfig.json's include leaks the node-builtins globals into the SPA program
// and fails the test below.
test('the SPA tsconfig compiles no file under scripts/', () => {
  const listed = listProjectFiles('tsconfig.json').map(normalisePath)
  const prefix = normalisePath(resolve(appRoot, 'scripts')) + '/'
  const leaked = listed.filter((path) => path.startsWith(prefix))
  assert.deepEqual(leaked, [], `the SPA TypeScript program lists files under scripts/: ${JSON.stringify(leaked)}`)
})

/** Result of one vue-tsc run over a project, without throwing on a type error. */
function vueTscResult(project: string): { status: number; output: string } {
  const vueTsc = resolve(appRoot, 'node_modules/vue-tsc/bin/vue-tsc.js')
  assert.ok(existsSync(vueTsc), `vue-tsc is missing at ${vueTsc} — install the package deps first`)
  try {
    const out = execFileSync(process.execPath, [vueTsc, '--noEmit', '-p', project], {
      cwd: appRoot,
      encoding: 'utf8',
      maxBuffer: 32 * 1024 * 1024,
    })
    return { status: 0, output: out }
  } catch (error) {
    const failure = error as { status?: number; stdout?: string | Buffer; stderr?: string | Buffer }
    return {
      status: failure.status ?? 1,
      output: `${String(failure.stdout ?? '')}${String(failure.stderr ?? '')}`,
    }
  }
}

// MUT:tsconfig-scripts-lib — widening `scripts/tsconfig.json`'s `lib` to
// include DOM lets this probe compile and fails the test below.
// MUT:tsconfig-scripts-types — dropping `"types": []` from
// `scripts/tsconfig.json` fails the same test below.
test('the scripts tsconfig refuses DOM types', () => {
  const raw = readFileSync(resolve(appRoot, 'scripts/tsconfig.json'), 'utf8')
  const config = JSON.parse(raw.replace(/^\s*\/\/.*$/gm, '')) as {
    compilerOptions?: { lib?: string[]; types?: string[] }
  }
  const lib = config.compilerOptions?.lib ?? []
  assert.ok(lib.includes('ES2022'), `scripts tsconfig lib lost ES2022: ${JSON.stringify(lib)}`)
  assert.ok(!lib.some((name) => /^dom/i.test(name)), `scripts tsconfig lib includes DOM: ${JSON.stringify(lib)}`)
  assert.deepEqual(config.compilerOptions?.types, [], 'scripts tsconfig must set "types": []')

  const probe = resolve(repoRoot, DOM_PROBE)
  writeFileSync(probe, 'const doc: Document = document\n')
  try {
    const scripts = vueTscResult('scripts/tsconfig.json')
    assert.ok(
      scripts.status !== 0,
      `the DOM probe compiled under scripts/tsconfig.json: ${scripts.output.slice(0, 400)}`,
    )
    assert.ok(
      /TS2304|TS2584/.test(scripts.output),
      `the DOM probe produced no TS2304/TS2584: ${scripts.output.slice(0, 600)}`,
    )
    const spa = vueTscResult('tsconfig.json')
    assert.ok(spa.status === 0, `the SPA program is affected by the DOM probe: ${spa.output.slice(0, 600)}`)
  } finally {
    rmSync(probe, { force: true })
  }
})

/** The `just` binary: `JUST_BIN`, the shared tool path, or whatever PATH has. */
function justBinary(): string {
  for (const candidate of [process.env.JUST_BIN, '/mnt/work/tools/just/just', 'just']) {
    if (candidate === undefined || candidate === '') continue
    try {
      execFileSync(candidate, ['--version'], { stdio: 'ignore' })
      return candidate
    } catch {
      // try the next candidate
    }
  }
  throw new Error('no just binary found: set JUST_BIN or put just on PATH')
}

/** Shape of the `just --dump --dump-format json` fields this pin reads. */
interface JustRecipe {
  body: unknown[][]
  dependencies?: { recipe: string }[]
}

interface JustDump {
  recipes: Record<string, JustRecipe>
}

/** The recipes just itself resolves to — with duplicate definitions, last wins. */
function justRecipeDump(): JustDump {
  const out = execFileSync(justBinary(), ['--dump', '--dump-format', 'json'], {
    cwd: repoRoot,
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  })
  return JSON.parse(out) as JustDump
}

function flattenFragment(fragment: unknown): string {
  if (typeof fragment === 'string') return fragment
  if (Array.isArray(fragment)) return fragment.map(flattenFragment).join('')
  return String(fragment)
}

function recipeLines(recipe: JustRecipe): string[] {
  return recipe.body.map((line) => flattenFragment(line))
}

const JUST_INVOKES = /^\s*just\s+([A-Za-z0-9_-]+)\b/

/** Recipes reachable from `start` through `just <name>` calls, depth-limited. */
function resolvedJustChain(dump: JustDump, start: string, maxDepth = 6): string[] {
  const seen: string[] = []
  const visit = (name: string, depth: number): void => {
    if (depth > maxDepth || seen.includes(name)) return
    seen.push(name)
    const recipe = dump.recipes[name]
    if (recipe === undefined) return
    for (const dependency of recipe.dependencies ?? []) visit(dependency.recipe, depth + 1)
    for (const line of recipeLines(recipe)) {
      if (line.trim().startsWith('#')) continue
      const match = JUST_INVOKES.exec(line)
      if (match !== null) visit(match[1], depth + 1)
    }
  }
  visit(start, 1)
  return seen
}

// MUT:ci-wires-test-js — a duplicate `ci` recipe without `just test-js`
// (last definition wins), a commented-out call inside `test-js`, and a deleted
// line all fail the test below; so does a decoy runner string placed in
// another recipe while `test-js` itself runs nothing.
//
// The walk also follows recipe dependencies (a `ci: test-js` form) — `just
// --dump` reports them under `dependencies`, not `body`. Aliases (`just tj`)
// are not followed: `just --dump` lists them separately and that shape stays
// fail-closed (red), never a silent green.
test('just resolves the ci recipe to a chain that runs scripts/run_tests.py', () => {
  const dump = justRecipeDump()
  const chain = resolvedJustChain(dump, 'ci')
  assert.ok(chain.includes('test-js'), `the resolved ci recipe does not reach test-js: ${JSON.stringify(chain)}`)
  const testJs = dump.recipes['test-js']
  assert.ok(testJs !== undefined, 'justfile has no test-js recipe')
  const runnable = recipeLines(testJs).filter((line) => !line.trim().startsWith('#'))
  assert.ok(
    runnable.some((line) => line.includes('scripts/run_tests.py')),
    `the test-js recipe does not run the count-holding runner: ${JSON.stringify(runnable)}`,
  )
})
