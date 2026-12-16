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

/** Best-effort cleanup that never masks the assertion that already fired. */
function quietGit(args: readonly string[]): void {
  try {
    execFileSync('git', args, { cwd: repoRoot, stdio: 'ignore' })
  } catch {
    // The assertion above already decided the test; this only folds the probe back.
  }
}

/** Scratch directory for probe files; removed again with the probe. */
const PROBE_DIR = 'packages/landing_page/scripts/.probe'

/**
 * Plant a probe file under a scratch directory inside the repo, run `fn`, then
 * remove it again — including on failure, so a red assertion cannot leave a
 * stray module-script behind for the next run.
 */
function withProbe(name: string, body: string, stage: boolean, fn: (rel: string) => void): void {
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

test('every allowlist entry is still a live module-script path', () => {
  const found = gitPaths(MODULE_SCRIPT_PATHS)
  for (const path of ALLOWED) {
    assert.ok(found.includes(path), `ALLOWED entry ${path} is stale — drop it`)
  }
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
 * The only tracked files allowed to mention `.mjs`, and why. Everything else is
 * a live referencer — a script path, a recipe, a comment — so reverting one
 * fails the scan below.
 */
const MJS_MENTIONS: readonly { path: string; why: string }[] = [
  {
    path: 'packages/landing_page/scripts/no-mjs-sources.test.ts',
    why: 'this pin names the extension it bans',
  },
  {
    path: 'packages/landing_page/scripts/publish.ts',
    why: 'reads the vite-emitted SSR bundle .stage/ssr/prerender.mjs',
  },
  {
    path: 'packages/landing_page/src/ssr/prerender.ts',
    why: 'doc comment naming the vite-emitted SSR bundle',
  },
  {
    path: 'packages/landing_page/vite.ssr.config.ts',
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
// allowlist, or revives one of the retired basenames, fails this test.
test('tracked .mjs mentions are exactly the classified allowlist', () => {
  const hits = mjsMentions()
  const allowed = new Set(MJS_MENTIONS.map((entry) => entry.path))
  const unexplained = hits.filter((hit) => !allowed.has(hit.path))
  assert.deepEqual(
    unexplained,
    [],
    `tracked .mjs mentions outside the explicit allowlist: ${JSON.stringify(unexplained)}`,
  )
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

// MUT:ci-wires-test-js — dropping `just test-js` from the justfile's ci recipe
// fails the test below.
test('justfile runs the count-holding runner from test-js and ci', () => {
  const text = readFileSync(resolve(repoRoot, 'justfile'), 'utf8')
  const body = (name: string): string => {
    const match = new RegExp(`^${name}:(?:\\s.*)?\\n((?:[ \\t]+.*\\n)+)`, 'm').exec(text)
    if (match === null) throw new Error(`justfile has no ${name}: recipe`)
    return match[1]
  }
  assert.ok(
    body('test-js').includes('scripts/run_tests.py'),
    `the test-js recipe must run the TAP-count-holding runner: ${JSON.stringify(body('test-js'))}`,
  )
  assert.ok(body('ci').includes('just test-js'), `the ci recipe must run test-js: ${JSON.stringify(body('ci'))}`)
})
