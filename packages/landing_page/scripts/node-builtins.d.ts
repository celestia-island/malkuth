// Minimal ambient declarations for the Node builtins the landing-page scripts
// use. `@types/node` is deliberately NOT a dependency of this private package:
// adding it would drag a lockfile change for types only, and the surface these
// scripts touch is small enough to state here. Anything beyond it is a real
// dependency decision, not a line to append to this file.

declare module 'node:child_process' {
  export interface SpawnSyncResult {
    status: number | null
    signal?: string | null
    error?: Error
  }
  export function spawnSync(
    file: string,
    args?: readonly string[],
    options?: { cwd?: string; stdio?: 'inherit' | 'ignore' | 'pipe' },
  ): SpawnSyncResult
  export function execFileSync(
    file: string,
    args?: readonly string[],
    options?: { cwd?: string; encoding?: 'utf8'; stdio?: 'inherit' | 'ignore' | 'pipe'; maxBuffer?: number },
  ): string
}

declare module 'node:fs' {
  export function existsSync(path: string): boolean
  export function readFileSync(path: string, encoding: 'utf8'): string
  export function readFileSync(path: string): Buffer
  export function readdirSync(path: string): string[]
  export function mkdirSync(path: string, options?: { recursive?: boolean }): string | undefined
  export function renameSync(from: string, to: string): void
  export function rmSync(path: string, options?: { recursive?: boolean; force?: boolean }): void
  export function statSync(path: string): { isFile(): boolean; isDirectory(): boolean }
  export function writeFileSync(path: string, data: string): void
}

declare module 'node:path' {
  export function dirname(path: string): string
  export function join(...parts: string[]): string
  export function relative(from: string, to: string): string
  export function resolve(...parts: string[]): string
}

declare module 'node:url' {
  export function fileURLToPath(url: string | URL): string
}

declare module 'node:crypto' {
  export interface Hash {
    update(data: string | Buffer): Hash
    digest(encoding: 'hex'): string
  }
  export function createHash(algorithm: string): Hash
}

declare module 'node:assert/strict' {
  interface Assert {
    (value: unknown, message?: string): void
    ok(value: unknown, message?: string): void
    equal(actual: unknown, expected: unknown, message?: string): void
    deepEqual(actual: unknown, expected: unknown, message?: string): void
  }
  const assert: Assert
  export default assert
}

declare module 'node:test' {
  export function test(name: string, fn: () => void | Promise<void>): void
}

declare const process: {
  readonly execPath: string
  readonly pid: number
  readonly env: Record<string, string | undefined>
  exit(code?: number): never
}

declare const console: {
  log(...values: unknown[]): void
  warn(...values: unknown[]): void
  error(...values: unknown[]): void
}

declare class Buffer {
  static byteLength(value: string): number
  readonly length: number
}

interface ImportMeta {
  url: string
}
