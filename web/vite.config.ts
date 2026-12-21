import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

// vite.config.ts runs in Node, but @types/node is deliberately not a dependency
// (the dependency list is pinned by the task), so env access is typed here.
const nodeEnv = (globalThis as { process?: { env?: Record<string, string | undefined> } }).process
  ?.env;

// The UI is served by `h serve` from web/dist under '/', and the dev server
// proxies /api to the Go server on 127.0.0.1:8848 (override with
// H_DEV_API, e.g. H_DEV_API=http://127.0.0.1:9000).
const devApiTarget = nodeEnv?.['H_DEV_API'] ?? 'http://127.0.0.1:8848';

// Test files that swap a module with `vi.mock`. A mocked module cannot be
// shared with the next file in the same worker, so these run isolated.
const MODULE_MOCK_TESTS = [
  'src/components/ide/EditorPane*.test.tsx',
  'src/components/share/SharePage.test.tsx',
  'src/components/session/VoiceButton.test.tsx',
  'src/components/settings/PluginCatalogSection.test.tsx',
  'src/components/settings/VoicePanel.test.tsx',
  'src/components/transcript/ReadAloudButton.test.tsx',
];

export default defineConfig({
  base: '/',
  plugins: [react()],
  build: {
    outDir: 'dist',
    // `npm run build` renames the old tree before Vite starts (see
    // scripts/clean-dist.cjs); letting Vite delete it as well hits ENOTEMPTY on
    // this Windows host and fails the build after a successful transform.
    emptyOutDir: false,
    // Source maps stay out of the binary (docs/02-architecture.md §10.1.7).
    sourcemap: false,
    target: 'es2022',
    reportCompressedSize: true,
    // Monaco's basic-language grammars each lazy-load a tiny chunk. Shipping 14
    // of them as separate files makes gzip pay a fresh dictionary per file
    // (~6 KB extra over the whole budget). One lazy `monaco-languages` chunk is
    // still only fetched when a language loads, after the eager 600 KiB gate.
    // The `*.contribution.js` modules stay out of the group: they run eagerly as
    // part of `monacoSetup`, and grouping them here made the chunk import its
    // own `_.contribution` helper back from `monacoSetup` (a circular chunk that
    // evaluated before `xp` was initialised, crashing language registration).
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: 'monaco-languages',
              includeDependenciesRecursively: false,
              test(moduleId: string): boolean {
                const normalized = moduleId.replace(/\\/g, '/');
                return /\/monaco-editor\/esm\/vs\/basic-languages\/[^/]+\/[^/]+\.js$/.test(
                  normalized,
                ) && !normalized.endsWith('/_.contribution.js') &&
                  !normalized.endsWith('.contribution.js');
              },
            },
          ],
        },
      },
    },
  },
  server: {
    proxy: {
      '/api': { target: devApiTarget, ws: true, changeOrigin: false },
      '/healthz': { target: devApiTarget, changeOrigin: false },
    },
  },
  test: {
    environment: 'jsdom',
    globals: false,
    restoreMocks: true,
    // The OS sandbox blocks `fork()` (vitest's default "forks" pool dies with
    // EPERM), so tests run in worker threads instead. This is an environment
    // constraint, not a test-design choice; the suite passes either way.
    pool: 'threads',
    fileParallelism: false,
    // A fresh worker per file cost ~1.5s of jsdom startup each, 71% of a 283s
    // run. Only the files above replace modules with `vi.mock`; those keep
    // their own worker, every other file shares one environment.
    projects: [
      {
        extends: true,
        test: { name: 'isolated', include: [...MODULE_MOCK_TESTS], isolate: true },
      },
      {
        extends: true,
        test: {
          name: 'shared',
          include: ['src/**/*.test.{ts,tsx}'],
          exclude: [...MODULE_MOCK_TESTS],
          isolate: false,
        },
      },
    ],
  },
});