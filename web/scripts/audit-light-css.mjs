// Static light-theme audit. It does not replace the runtime visibility audit:
// it answers a different question — every colour declaration in the hand-written
// CSS is either a token or a deliberate composition, and every text/surface
// token pair meets the same 4.5 threshold the runtime pass uses.
//
// The input is the light block in tokens.css, resolved through --static-* and
// color-mix. `styles.css` and `styles/*.css` may only name tokens; a literal
// colour there is a finding, not a style choice, because the next theme has no
// way to override it.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const src = path.resolve(here, '..', 'src');
const tokensPath = path.join(src, 'styles', 'base', 'tokens.css');
const tokensText = fs.readFileSync(tokensPath, 'utf8');

function blockBetween(text, startMarker, endMarker) {
  const start = text.indexOf(startMarker);
  if (start < 0) throw new Error(`missing ${startMarker}`);
  const end = text.indexOf(endMarker, start);
  if (end < 0) throw new Error(`missing ${endMarker}`);
  return text.slice(start, end);
}

const rootBlock = blockBetween(tokensText, ':root {', '\n}');
const lightBlock = blockBetween(tokensText, ":root,\nhtml[data-theme='light'] {", '\n}');
const vars = {};
for (const block of [rootBlock, lightBlock]) {
  for (const m of block.matchAll(/^  --([a-z0-9-]+):\s*([^;]+);/gim)) vars[m[1]] = m[2].trim();
}
const appRoot = blockBetween(fs.readFileSync(path.join(src, 'styles.css'), 'utf8'), ':root {', '\n}');
for (const m of appRoot.matchAll(/^  --([a-z0-9-]+):\s*([^;]+);/gim)) vars[m[1]] = m[2].trim();

function rgb(value) {
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.exec(value);
  if (hex) {
    let digits = hex[1];
    if (digits.length === 3) {
      digits = digits.split('').map((digit) => digit + digit).join('');
    }
    return {
      r: parseInt(digits.slice(0, 2), 16),
      g: parseInt(digits.slice(2, 4), 16),
      b: parseInt(digits.slice(4, 6), 16),
      a: digits.length === 8 ? parseInt(digits.slice(6, 8), 16) / 255 : 1,
    };
  }
  const m = /^rgb\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\)$/i.exec(value);
  if (m) return { r: Number(m[1]), g: Number(m[2]), b: Number(m[3]), a: 1 };
  const m2 = /^rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([0-9.]+)\s*\)$/i.exec(value);
  if (m2) return { r: Number(m2[1]), g: Number(m2[2]), b: Number(m2[3]), a: Number(m2[4]) };
  return null;
}

function mix(a, b, percent) {
  const p = percent / 100;
  return {
    r: a.r * p + b.r * (1 - p),
    g: a.g * p + b.g * (1 - p),
    b: a.b * p + b.b * (1 - p),
    a: 1,
  };
}

function resolve(name, depth = 0) {
  if (depth > 8) return null;
  const value = vars[name];
  if (value === undefined) return null;
  const direct = rgb(value);
  if (direct) return direct;
  const ref = /^var\(--([a-z0-9-]+)\)$/i.exec(value);
  if (ref) return resolve(ref[1], depth + 1);
  const mixed = /^color-mix\(in srgb,\s*var\(--([a-z0-9-]+)\)\s+([0-9.]+)%,\s*var\(--([a-z0-9-]+)\)\)$/i.exec(value);
  if (mixed) {
    const a = resolve(mixed[1], depth + 1);
    const b = resolve(mixed[3], depth + 1);
    if (a && b) return mix(a, b, Number(mixed[2]));
  }
  return null;
}

function luminance(c) {
  const f = (v) => {
    v /= 255;
    return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b);
}
function contrast(a, b) {
  const l1 = luminance(a);
  const l2 = luminance(b);
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

const roleNames = ['text', 'text-muted', 'text-faint', 'accent', 'good', 'warn', 'bad'];
const surfaces = ['bg', 'bg-raised', 'bg-nav', 'bg-sunken'];
const low = [];
for (const role of roleNames) {
  const fg = resolve(role);
  if (!fg) {
    low.push({ pair: role, problem: 'token does not resolve' });
    continue;
  }
  for (const surface of surfaces) {
    const bg = resolve(surface);
    if (!bg) continue;
    const ratio = contrast(fg, bg);
    if (ratio + 0.02 < 4.5) {
      low.push({
        pair: `${role} on ${surface}`,
        ratio: Number(ratio.toFixed(2)),
        fg: `${Math.round(fg.r)},${Math.round(fg.g)},${Math.round(fg.b)}`,
        bg: `${Math.round(bg.r)},${Math.round(bg.g)},${Math.round(bg.b)}`,
      });
    }
    // Only callout roles with a real tinted surface in styles.css: the user
    // bubble is accent at 14%, warning bands are warn at 8–10%. Other roles
    // never sit on their own tint, so pairing them with one would invent a
    // surface the stylesheet does not have.
    const tintPercent = { accent: 14, warn: 10 }[role];
    if (tintPercent !== undefined && surface === 'bg-raised') {
      const tinted = mix(fg, bg, tintPercent);
      const tintRatio = contrast(fg, tinted);
      if (tintRatio + 0.02 < 4.5) {
        low.push({
          pair: `${role} on ${surface}+${role} ${tintPercent}%`,
          ratio: Number(tintRatio.toFixed(2)),
        });
      }
    }
  }
}
for (const [fgName, bgName] of [['on-accent', 'accent'], ['action-primary-text', 'action-primary']]) {
  const fg = resolve(fgName);
  const bg = resolve(bgName);
  if (fg && bg) {
    const ratio = contrast(fg, bg);
    if (ratio + 0.02 < 4.5) low.push({ pair: `${fgName} on ${bgName}`, ratio: Number(ratio.toFixed(2)) });
  }
}

const cssFiles = [path.join(src, 'styles.css')];
for (const name of fs.readdirSync(path.join(src, 'styles'))) {
  if (name.endsWith('.css') && name !== 'tokens.css') cssFiles.push(path.join(src, 'styles', name));
}
for (const dir of ['components', 'frame']) {
  const walk = (at) => {
    for (const name of fs.readdirSync(at)) {
      const full = path.join(at, name);
      const stat = fs.statSync(full);
      if (stat.isDirectory()) walk(full);
      else if (name.endsWith('.css')) cssFiles.push(full);
    }
  };
  const at = path.join(src, dir);
  if (fs.existsSync(at)) walk(at);
}

const declarations = [];
const literal = [];
const colorProp = /^\s*((?:color|background(?:-color)?|border(?:-(?:top|right|bottom|left))?(?:-color)?|fill|stroke|box-shadow|text-shadow|outline-color|--[a-z0-9-]+))\s*:\s*([^;]+);/gim;
// A `var(--token, #fallback)` is deliberate: the fallback is only reached when
// the theme itself failed to load (the error boundary), not a colour the theme
// must override. Strip those fallbacks before looking for literals. The loop
// peels nested fallbacks inside out.
function withoutVarFallbacks(value) {
  let out = value;
  for (let depth = 0; depth < 8; depth += 1) {
    const next = out.replace(/var\(\s*--[a-z0-9-]+\s*,\s*(?:[^()]|\([^()]*\))*\)/gi, 'var()');
    if (next === out) break;
    out = next;
  }
  return out;
}
for (const file of cssFiles) {
  const text = fs.readFileSync(file, 'utf8');
  const rel = path.relative(src, file).replaceAll('\\', '/');
  for (const m of text.matchAll(colorProp)) {
    const prop = m[1];
    const value = m[2].trim();
    const line = text.slice(0, m.index).split('\n').length;
    declarations.push({ file: rel, line, prop, value });
    if (!/^(color|background|border|fill|stroke|box-shadow|text-shadow|outline|--)/.test(prop)) continue;
    const literals = withoutVarFallbacks(value).match(/#[0-9a-f]{3,8}|rgba?\(|hsla?\(/gi);
    if (literals) {
      // A literal inside color-mix still names a surface the theme cannot
      // override; report it rather than treating the wrapper as a token.
      literal.push({ file: rel, line, prop, value, literals });
    }
  }
}

console.log(JSON.stringify({
  theme: 'light',
  declarations: declarations.length,
  files: cssFiles.length,
  lowContrast: low,
  hardcoded: literal,
  hardcodedCount: literal.length,
}, null, 2));
if (low.length > 0 || literal.length > 0) process.exitCode = 1;
