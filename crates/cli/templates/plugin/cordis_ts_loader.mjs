// Loader-thread TypeScript hook for Node versions that have `module.register`
// but not `module.registerHooks` (22.12–22.14). It mirrors the inline hook in
// cordis_runtime.mjs: resolve `.js`/extensionless specifiers to TS sources and
// transform `.ts/.mts/.cts/.tsx` using the built-in stripper when available or
// the plugin's own typescript/esbuild otherwise.

import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { transformTsx } from './cordis_tsx.mjs';

let parentURL = import.meta.url;
let strip = null;
let transpiler = null;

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
  try {
    const moduleApi = await import('node:module');
    if (typeof moduleApi.stripTypeScriptTypes === 'function') {
      strip = moduleApi.stripTypeScriptTypes;
    }
  } catch (error) {
    // old runtime: rely on the optional transpiler
  }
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
  if (tsx && transpiler) {
    transformed = transpiler(source, filePath, true);
  } else if (tsx) {
    if (!strip) {
      throw new Error(
        `[dsh] cannot load ${filePath}: this Node.js runtime cannot strip TypeScript; ` +
          'upgrade to Node 22.15+ or install typescript/esbuild in the plugin',
      );
    }
    transformed = strip(transformTsx(source, filePath), { mode: 'transform' });
  } else if (!strip) {
    if (!transpiler) {
      throw new Error(
        `[dsh] cannot load ${filePath}: install typescript or esbuild in the plugin or upgrade Node`,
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
    transformed = transpiler
      ? transpiler(source, filePath, false)
      : strip(source, { mode: 'transform' });
    format = 'commonjs';
  }
  return { format, source: transformed, shortCircuit: true };
}