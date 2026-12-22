// Loader-thread TypeScript hook for Node versions that have `module.register`
// but not `module.registerHooks` (22.12–22.14). It mirrors the inline hook in
// cordis_runtime.mjs: resolve `.js`/extensionless specifiers to TS sources and
// transform `.ts/.mts/.cts/.tsx` with the bundled sucrase build (no local
// typescript/esbuild dependency needed). If the bundle is missing it falls
// back to Node's built-in stripper or a plugin-local transpiler.

import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { transformTsx } from './cordis_tsx.mjs';

let parentURL = import.meta.url;
let strip = null;
let transpiler = null;
let sucraseTransform = null;

function loadBundledSucrase() {
  if (typeof sucraseTransform === 'function') return sucraseTransform;
  try {
    const base =
      typeof parentURL === 'string' && parentURL.startsWith('file:')
        ? dirname(fileURLToPath(parentURL))
        : process.cwd();
    const require = createRequire(join(base, 'cordis_runtime.mjs'));
    const mod = require(join(base, 'sucrase.bundle.cjs'));
    if (mod && typeof mod.transform === 'function') sucraseTransform = mod.transform;
  } catch (error) {
    sucraseTransform = null;
  }
  return sucraseTransform;
}

function transformWithSucrase(source, filePath, tsx) {
  if (typeof sucraseTransform !== 'function') return null;
  const options = {
    transforms: tsx ? ['typescript', 'jsx'] : ['typescript'],
    filePath,
    jsxRuntime: 'automatic',
    jsxImportSource: '@h-agent/cordis-jsx-runtime',
    production: true,
  };
  try {
    return sucraseTransform(source, options).code;
  } catch (error) {
    if (!tsx && /[<>]/.test(source)) {
      try {
        return sucraseTransform(source, {
          ...options,
          transforms: ['typescript', 'jsx'],
        }).code;
      } catch (inner) {
        // report the original error below
      }
    }
    const message = error && error.message ? error.message : String(error);
    throw new Error(`[dsh] cannot transform ${filePath}: ${message}`);
  }
}

function makeTypeScriptTranspiler(ts) {
  return (source, filePath, tsx) => {
    const out = ts.transpileModule(source, {
      fileName: filePath,
      compilerOptions: {
        module: ts.ModuleKind.ESNext,
        target: ts.ScriptTarget.ES2022,
        jsx: tsx ? ts.JsxEmit.ReactJSX : ts.JsxEmit.None,
        inlineSourceMap: false,
      },
    });
    return out.outputText;
  };
}

function makeEsbuildTranspiler(esbuild) {
  return (source, filePath) => {
    const out = esbuild.transformSync(source, {
      loader: /\.tsx$/i.test(filePath) ? 'tsx' : 'ts',
      format: 'esm',
      target: 'es2022',
      sourcefile: filePath,
    });
    return out.code;
  };
}

export async function initialize(data) {
  if (data && typeof data.parentURL === 'string') parentURL = data.parentURL;
  loadBundledSucrase();
  try {
    const moduleApi = await import('node:module');
    if (typeof moduleApi.stripTypeScriptTypes === 'function') {
      strip = moduleApi.stripTypeScriptTypes;
    }
  } catch (error) {
    // old runtime: rely on the bundled sucrase or optional transpiler
  }
  if (typeof sucraseTransform === 'function') return;
  if (!strip || !transpiler) {
    try {
      const require = createRequire(parentURL);
      try {
        const ts = require('typescript');
        if (ts && typeof ts.transpileModule === 'function') {
          transpiler = makeTypeScriptTranspiler(ts);
        }
      } catch (error) {
        const esbuild = require('esbuild');
        if (esbuild && typeof esbuild.transformSync === 'function') {
          transpiler = makeEsbuildTranspiler(esbuild);
        }
      }
    } catch (error) {
      // no optional transpiler available
    }
  }
}

function isTypeScriptFile(url) {
  return (
    typeof url === 'string' &&
    url.startsWith('file:') &&
    /\.(ts|mts|cts|tsx)$/.test(new URL(url).pathname)
  );
}

function rewriteTsSpecifier(specifier) {
  if (/\.jsx?$/i.test(specifier)) {
    return [
      specifier.replace(/\.jsx$/i, '.tsx'),
      specifier.replace(/\.js$/i, '.ts'),
      specifier.replace(/\.js$/i, '.mts'),
    ];
  }
  if (!/\.[^./\\]+$/.test(specifier)) {
    return [
      specifier,
      `${specifier}.ts`,
      `${specifier}.mts`,
      `${specifier}.tsx`,
      `${specifier}.cts`,
    ];
  }
  return [];
}

export async function resolve(specifier, context, nextResolve) {
  try {
    return await nextResolve(specifier, context);
  } catch (error) {
    if (
      typeof specifier === 'string' &&
      (specifier.startsWith('.') || specifier.startsWith('/') || specifier.startsWith('file:'))
    ) {
      for (const attempt of rewriteTsSpecifier(specifier)) {
        try {
          return await nextResolve(attempt, context);
        } catch (inner) {
          // try the next candidate
        }
      }
    }
    throw error;
  }
}

export async function load(url, context, nextLoad) {
  if (!isTypeScriptFile(url)) return nextLoad(url, context);
  const filePath = fileURLToPath(url);
  const source = readFileSync(filePath, 'utf8');
  const tsx = /\.tsx$/i.test(filePath);
  let transformed;
  const viaSucrase = transformWithSucrase(source, filePath, tsx);
  if (viaSucrase !== null) {
    transformed = viaSucrase;
  } else if (tsx && transpiler) {
    transformed = transpiler(source, filePath, true);
  } else if (tsx) {
    if (!strip) {
      throw new Error(
        `[dsh] cannot load ${filePath}: sucrase.bundle.cjs is missing and this Node.js runtime cannot strip TypeScript; ` +
          're-import the plugin or install typescript/esbuild in the plugin',
      );
    }
    transformed = strip(transformTsx(source, filePath), { mode: 'transform' });
  } else if (!strip) {
    if (!transpiler) {
      throw new Error(
        `[dsh] cannot load ${filePath}: sucrase.bundle.cjs is missing; re-import the plugin or install typescript/esbuild in the plugin`,
      );
    }
    transformed = transpiler(source, filePath, false);
  } else {
    try {
      transformed = strip(source, { mode: 'transform' });
    } catch (error) {
      if (transpiler) transformed = transpiler(source, filePath, false);
      else throw error;
    }
  }
  let format = 'module';
  if (/\.cts$/i.test(filePath) && !/\b(?:import|export)\b/.test(source)) {
    if (viaSucrase === null) {
      transformed = transpiler
        ? transpiler(source, filePath, false)
        : strip(source, { mode: 'transform' });
    }
    format = 'commonjs';
  }
  return { format, source: transformed, shortCircuit: true };
}
