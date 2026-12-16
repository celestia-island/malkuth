// Repo-level pin for the workspace rule that source trees carry no `.mjs`
// (AGENTS「工具脚本」, 2026-12-16): `.mjs` is never a source file, `.js` only a
// build output. Node runs the landing-page build scripts as TypeScript
// directly (type stripping), so this package has no compiler step and this
// file is the only place a stray module-script can be stopped.
//
// MUT:no-mjs-sources — add any tracked `*.mjs` / `*.cjs` outside ALLOWED and
// this test must fail; delete it again and the same run must pass.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { dirname, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

/** The repository root (this file lives in `packages/landing_page/scripts/`). */
const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../../..')

/**
 * Module-script sources still allowed in the tree. Empty on purpose: the
 * allowlist is explicit so a new file has to be argued for here instead of
 * slipping in as a green build.
 */
const ALLOWED: readonly string[] = []

/**
 * Repo-relative paths out of one `git ls-files` invocation.
 *
 * `--cached` is the index, which is what a commit carries; `--others
 * --exclude-standard` adds files that exist on disk but are not tracked yet, so
 * a `git add -N`-style placeholder or a freshly written file is caught before
 * it is committed.
 */
function gitPaths(args: readonly string[]): string[] {
  const out = execFileSync('git', ['ls-files', '-z', ...args], {
    cwd: repoRoot,
    encoding: 'utf8',
  })
  return [...new Set(out.split('\u0000').filter((path) => path.length > 0))].sort()
}

const MODULE_SCRIPT_PATHS = ['--cached', '--others', '--exclude-standard', '--', '*.mjs', '*.cjs']

test('no .mjs/.cjs sources outside the explicit allowlist', () => {
  const found = gitPaths(MODULE_SCRIPT_PATHS)
  const unexpected = found.filter((path) => !ALLOWED.includes(path))
  assert.deepEqual(
    unexpected,
    [],
    'tracked module-script sources are banned (AGENTS tool-script rule): retype them as ' +
      'TypeScript or Python, or add the path to ALLOWED with a reason',
  )
})

test('every allowlist entry is still a live module-script path', () => {
  const found = gitPaths(MODULE_SCRIPT_PATHS)
  for (const path of ALLOWED) {
    assert.ok(found.includes(path), `ALLOWED entry ${path} is stale — drop it`)
  }
})

// The pin above passes on an empty list, which is also what a mis-typed pathspec
// produces. Two positive controls keep the silence honest: the invocation itself
// reads the index, and the union channel sees a file that is not committed yet.
test('the scan invocation reads the repository index', () => {
  const tracked = gitPaths(['--cached', '--', 'packages/landing_page/package.json'])
  assert.deepEqual(
    tracked,
    ['packages/landing_page/package.json'],
    `git ls-files returned ${JSON.stringify(tracked)} — the scan root or the pathspec is wrong`,
  )
})

test('the union channel sees files that are not committed yet', () => {
  // This is the channel the pin relies on for an unstaged file: it must not be
  // silently empty just because nothing has been committed.
  const union = gitPaths(['--cached', '--others', '--exclude-standard', '--', 'packages/landing_page/scripts/*.ts'])
  assert.ok(
    union.includes('packages/landing_page/scripts/build.ts'),
    `the --cached/--others union cannot see the landing-page scripts: ${JSON.stringify(union)}`,
  )
})
