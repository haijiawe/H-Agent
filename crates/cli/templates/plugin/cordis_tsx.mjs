// Built-in JSX/TSX lowering for the Cordis compatibility runtime.
//
// Node strips TypeScript syntax but rejects JSX. Imported DSH plugins may ship
// unbuilt `.tsx`, so this module rewrites JSX elements into the same automatic
// runtime calls `tsc --jsx react-jsx` / esbuild emit, leaving TypeScript syntax
// in place for `module.stripTypeScriptTypes` to remove afterwards. It covers
// the element/attribute/children forms plugin code actually uses; anything it
// cannot parse is left untouched so the caller reports a real syntax error.

const HELPER_IMPORT =
  'import { jsx as __h_jsx, jsxs as __h_jsxs, Fragment as __h_Fragment } from "@h-agent/cordis-jsx-runtime";\n';

const EXPRESSION_KEYWORDS = new Set([
  'return',
  'case',
  'throw',
  'yield',
  'await',
  'else',
  'do',
  'typeof',
  'void',
  'delete',
  'new',
  'in',
  'of',
  'instanceof',
  'default',
]);

const EXPRESSION_PUNCT = new Set([
  '(',
  '[',
  '{',
  '}',
  ',',
  ';',
  ':',
  '=',
  '=>',
  '?',
  '!',
  '&&',
  '||',
  '??',
  '+',
  '-',
  '*',
  '/',
  '%',
  '&',
  '|',
  '^',
  '~',
  '==',
  '===',
  '!=',
  '!==',
  '<',
  '<=',
  '>',
  '>=',
  '<<',
  '>>',
  '>>>',
]);

function isIdentStart(ch) {
  return /[A-Za-z_$]/.test(ch);
}

function isIdentPart(ch) {
  return /[\w$]/.test(ch);
}

function skipString(src, i) {
  const quote = src[i];
  i += 1;
  while (i < src.length) {
    const ch = src[i];
    if (ch === '\\') {
      i += 2;
      continue;
    }
    if (ch === quote) return i + 1;
    i += 1;
  }
  return src.length;
}

function skipTemplate(src, i) {
  i += 1;
  while (i < src.length) {
    const ch = src[i];
    if (ch === '\\') {
      i += 2;
      continue;
    }
    if (ch === '`') return i + 1;
    if (ch === '$' && src[i + 1] === '{') {
      const braced = readBraced(src, i + 1);
      if (!braced) return src.length;
      i = braced.end;
      continue;
    }
    i += 1;
  }
  return src.length;
}

function skipRegex(src, i) {
  i += 1;
  let inClass = false;
  while (i < src.length) {
    const ch = src[i];
    if (ch === '\\') {
      i += 2;
      continue;
    }
    if (ch === '[') inClass = true;
    else if (ch === ']') inClass = false;
    else if (ch === '/' && !inClass) {
      i += 1;
      while (i < src.length && /[a-z]/i.test(src[i])) i += 1;
      return i;
    } else if (ch === '\n') {
      return i;
    }
    i += 1;
  }
  return i;
}

function skipComment(src, i) {
  if (src[i] !== '/') return i;
  if (src[i + 1] === '/') {
    const end = src.indexOf('\n', i + 2);
    return end < 0 ? src.length : end;
  }
  if (src[i + 1] === '*') {
    const end = src.indexOf('*/', i + 2);
    return end < 0 ? src.length : end + 2;
  }
  return i;
}

function skipTrivia(src, i) {
  while (i < src.length) {
    const ch = src[i];
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if (ch === '/' && (src[i + 1] === '/' || src[i + 1] === '*')) {
      i = skipComment(src, i);
      continue;
    }
    break;
  }
  return i;
}

// Read `{...}` starting at the opening brace, honouring nested braces,
// strings, templates and comments. Returns the raw inner text and the index
// just past the closing brace.
function readBraced(src, open) {
  if (src[open] !== '{') return null;
  let depth = 0;
  let i = open;
  let prev = null;
  while (i < src.length) {
    const ch = src[i];
    if (ch === "'" || ch === '"') {
      i = skipString(src, i);
      prev = { type: 'value' };
      continue;
    }
    if (ch === '`') {
      i = skipTemplate(src, i);
      prev = { type: 'value' };
      continue;
    }
    if (ch === '/' && (src[i + 1] === '/' || src[i + 1] === '*')) {
      i = skipComment(src, i);
      continue;
    }
    if (ch === '/' && canStartExpression(prev) && !isClosingTagSlash(prev, src, i)) {
      i = skipRegex(src, i);
      prev = { type: 'value' };
      continue;
    }
    if (ch === '{') {
      depth += 1;
      if (depth === 1) {
        i += 1;
        continue;
      }
      prev = { type: 'punct', value: '{' };
      i += 1;
      continue;
    }
    if (ch === '}') {
      depth -= 1;
      if (depth === 0) {
        return { inner: src.slice(open + 1, i), end: i + 1 };
      }
      prev = { type: 'punct', value: '}' };
      i += 1;
      continue;
    }
    if (isIdentStart(ch)) {
      let j = i + 1;
      while (j < src.length && isIdentPart(src[j])) j += 1;
      prev = { type: 'word', value: src.slice(i, j) };
      i = j;
      continue;
    }
    if (/\d/.test(ch)) {
      let j = i + 1;
      while (j < src.length && /[\w.]/.test(src[j])) j += 1;
      prev = { type: 'value' };
      i = j;
      continue;
    }
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if (ch === '=' && src[i + 1] === '>') {
      prev = { type: 'punct', value: '=>' };
      i += 2;
      continue;
    }
    prev = { type: 'punct', value: ch };
    i += 1;
  }
  return null;
}

function canStartExpression(prev) {
  if (!prev) return true;
  if (prev.type === 'punct') return EXPRESSION_PUNCT.has(prev.value);
  if (prev.type === 'word') return EXPRESSION_KEYWORDS.has(prev.value);
  return false;
}

function isClosingTagSlash(prev, src, i) {
  // `</tag>` inside a JSX expression is not a regex literal even though `<`
  // sits in expression position.
  if (src[i + 1] === '/') return true;
  return prev && prev.type === 'punct' && prev.value === '<';
}

function canStartJsx(prev) {
  if (!prev) return true;
  if (prev.type === 'punct') return EXPRESSION_PUNCT.has(prev.value);
  if (prev.type === 'word') return EXPRESSION_KEYWORDS.has(prev.value);
  return false;
}

// `<T,>(x: T) => x`, `<T extends U>(...)`, `<T = unknown>(...)` are generic
// arrow functions, not JSX elements.
function looksLikeGenericArrow(src, i) {
  const rest = src.slice(i, i + 240);
  if (/^<\s*[A-Za-z_$][\w$]*\s*(?:,|extends\b|=)/.test(rest)) return true;
  if (/^<\s*const\s+[A-Za-z_$][\w$]*\s*(?:,|extends\b|=)/.test(rest)) return true;
  return false;
}

function decodeEntities(text) {
  return text.replace(/&(#x?[0-9a-f]+|[a-z]+);/gi, (whole, body) => {
    const lower = body.toLowerCase();
    if (lower === 'amp') return '&';
    if (lower === 'lt') return '<';
    if (lower === 'gt') return '>';
    if (lower === 'quot') return '"';
    if (lower === 'apos') return "'";
    if (lower === 'nbsp') return '\u00a0';
    if (lower.startsWith('#x')) {
      const code = Number.parseInt(lower.slice(2), 16);
      return Number.isFinite(code) ? String.fromCodePoint(code) : whole;
    }
    if (lower.startsWith('#')) {
      const code = Number.parseInt(lower.slice(1), 10);
      return Number.isFinite(code) ? String.fromCodePoint(code) : whole;
    }
    return whole;
  });
}

function normalizeText(raw) {
  if (raw.trim() === '') return '';
  const lines = raw.split(/\r\n|\n|\r/);
  let lastNonEmpty = -1;
  for (let i = lines.length - 1; i >= 0; i -= 1) {
    if (lines[i].trim() !== '') {
      lastNonEmpty = i;
      break;
    }
  }
  let out = '';
  for (let i = 0; i < lines.length; i += 1) {
    let line = lines[i].replace(/\t/g, ' ');
    if (i !== 0) line = line.replace(/^ +/, '');
    if (i !== lines.length - 1) line = line.replace(/ +$/, '');
    if (line !== '') {
      if (i !== lastNonEmpty) line += ' ';
      out += line;
    }
  }
  return out;
}

// JSX children keep spread markers (`{...items}`) so a single spread child
// becomes `[...items]` instead of the invalid `children: ...items`.
function describeChildren(children) {
  if (children.length === 0) return null;
  const spread = children.some((child) => child.spread);
  const codes = children.map((child) => child.code);
  if (!spread && codes.length === 1) {
    return { text: codes[0], multiple: false };
  }
  if (!spread) {
    return { text: `[${codes.join(', ')}]`, multiple: true };
  }
  return { text: `[${codes.join(', ')}]`, multiple: true };
}

function tagExpression(tag) {
  if (/^[a-z]/.test(tag) || tag.includes('-') || tag.includes(':')) {
    return JSON.stringify(tag);
  }
  return tag;
}

function parseJsxElement(src, start, state) {
  if (src[start] !== '<') return null;
  let i = start + 1;
  let tag = null;
  let fragment = false;
  if (src[i] === '>') {
    fragment = true;
    i += 1;
  } else {
    const match = /^[A-Za-z_$][\w$.-]*(?::[A-Za-z_$][\w$.-]*)?/.exec(
      src.slice(i, i + 200),
    );
    if (!match) return null;
    tag = match[0];
    i += tag.length;
    // Optional TypeScript type arguments on the element: `<List<Item> ...>`.
    if (src[i] === '<') {
      let depth = 0;
      let j = i;
      while (j < src.length) {
        const ch = src[j];
        if (ch === '<') depth += 1;
        else if (ch === '>') {
          depth -= 1;
          if (depth === 0) {
            j += 1;
            break;
          }
        } else if (ch === '\n' || ch === ';') {
          return null;
        }
        j += 1;
      }
      if (depth !== 0) return null;
      i = j;
    }
  }

  const props = [];
  let keyProp = null;
  let selfClosing = false;
  if (!fragment) {
    while (true) {
      i = skipTrivia(src, i);
      if (src.startsWith('/>', i)) {
        selfClosing = true;
        i += 2;
        break;
      }
      if (src[i] === '>') {
        i += 1;
        break;
      }
      if (src[i] === '{') {
        const braced = readBraced(src, i);
        if (!braced) return null;
        const spread = braced.inner.trim();
        if (!spread.startsWith('...')) return null;
        props.push(`...${lowerExpression(spread.slice(3), state)}`);
        i = braced.end;
        continue;
      }
      const attrMatch = /^[A-Za-z_$][\w$:-]*/.exec(src.slice(i, i + 200));
      if (!attrMatch) return null;
      const attr = attrMatch[0];
      i += attr.length;
      i = skipTrivia(src, i);
      let value = 'true';
      if (src[i] === '=') {
        i += 1;
        i = skipTrivia(src, i);
        if (src[i] === '"' || src[i] === "'") {
          const end = skipString(src, i);
          value = JSON.stringify(decodeEntities(src.slice(i + 1, end - 1)));
          i = end;
        } else if (src[i] === '{') {
          const braced = readBraced(src, i);
          if (!braced) return null;
          value = `(${lowerExpression(braced.inner, state)})`;
          i = braced.end;
        } else if (src[i] === '<') {
          const child = parseJsxElement(src, i, state);
          if (!child) return null;
          value = child.code;
          i = child.end;
        } else {
          return null;
        }
      }
      if (attr === 'key') keyProp = value;
      else props.push(`${JSON.stringify(attr)}: ${value}`);
    }
  }

  let children = [];
  if (!selfClosing) {
    const parsed = parseChildren(src, i, state, fragment ? null : tag);
    if (!parsed) return null;
    children = parsed.children;
    i = parsed.end;
  }

  if (fragment) {
    state.used = true;
    const described = describeChildren(children);
    const propsText = described ? `{ children: ${described.text} }` : '{}';
    const helper = described && described.multiple ? '__h_jsxs' : '__h_jsx';
    return { code: `${helper}(__h_Fragment, ${propsText})`, end: i };
  }

  state.used = true;
  const entries = [...props];
  const described = describeChildren(children);
  if (described) entries.push(`children: ${described.text}`);
  const propsText = entries.length === 0 ? '{}' : `{ ${entries.join(', ')} }`;
  const helper = described && described.multiple ? '__h_jsxs' : '__h_jsx';
  const type = tagExpression(tag);
  const code =
    keyProp !== null
      ? `${helper}(${type}, ${propsText}, ${keyProp})`
      : `${helper}(${type}, ${propsText})`;
  return { code, end: i };
}

function parseChildren(src, start, state, tag) {
  let i = start;
  const children = [];
  while (i < src.length) {
    const ch = src[i];
    if (ch === '<') {
      if (src[i + 1] === '/') {
        i += 2;
        i = skipTrivia(src, i);
        if (tag === null) {
          if (src[i] !== '>') return null;
          return { children, end: i + 1 };
        }
        if (!src.startsWith(tag, i)) return null;
        i += tag.length;
        i = skipTrivia(src, i);
        if (src[i] !== '>') return null;
        return { children, end: i + 1 };
      }
      const child = parseJsxElement(src, i, state);
      if (!child) return null;
      children.push({ code: child.code, spread: false });
      i = child.end;
      continue;
    }
    if (ch === '{') {
      const braced = readBraced(src, i);
      if (!braced) return null;
      const inner = braced.inner.trim();
      if (inner !== '' && !inner.startsWith('/*')) {
        if (inner.startsWith('...')) {
          children.push({ code: `...${lowerExpression(inner.slice(3), state)}`, spread: true });
        } else {
          children.push({ code: lowerExpression(braced.inner, state), spread: false });
        }
      }
      i = braced.end;
      continue;
    }
    let j = i;
    while (j < src.length && src[j] !== '<' && src[j] !== '{') j += 1;
    const text = normalizeText(decodeEntities(src.slice(i, j)));
    if (text !== '') children.push({ code: JSON.stringify(text), spread: false });
    i = j;
  }
  return null;
}

function lowerTemplate(src, start, state) {
  let i = start + 1;
  let out = '`';
  while (i < src.length) {
    const ch = src[i];
    if (ch === '\\') {
      out += src.slice(i, i + 2);
      i += 2;
      continue;
    }
    if (ch === '`') {
      return { code: `${out}\``, end: i + 1 };
    }
    if (ch === '$' && src[i + 1] === '{') {
      const braced = readBraced(src, i + 1);
      if (!braced) return null;
      out += `\${${lowerExpression(braced.inner, state)}}`;
      i = braced.end;
      continue;
    }
    out += ch;
    i += 1;
  }
  return null;
}

function lowerExpression(inner, state) {
  return transformCode(inner, state).trim();
}

function transformCode(src, state) {
  let out = '';
  let i = 0;
  let prev = null;
  const n = src.length;
  while (i < n) {
    const ch = src[i];
    if (ch === "'" || ch === '"') {
      const end = skipString(src, i);
      out += src.slice(i, end);
      i = end;
      prev = { type: 'value' };
      continue;
    }
    if (ch === '`') {
      const lowered = lowerTemplate(src, i, state);
      if (lowered) {
        out += lowered.code;
        i = lowered.end;
      } else {
        const end = skipTemplate(src, i);
        out += src.slice(i, end);
        i = end;
      }
      prev = { type: 'value' };
      continue;
    }
    if (ch === '/' && (src[i + 1] === '/' || src[i + 1] === '*')) {
      const end = skipComment(src, i);
      out += src.slice(i, end);
      i = end;
      continue;
    }
    if (ch === '/' && canStartExpression(prev) && !isClosingTagSlash(prev, src, i)) {
      const end = skipRegex(src, i);
      out += src.slice(i, end);
      i = end;
      prev = { type: 'value' };
      continue;
    }
    if (isIdentStart(ch)) {
      let j = i + 1;
      while (j < n && isIdentPart(src[j])) j += 1;
      const word = src.slice(i, j);
      out += word;
      i = j;
      prev = { type: 'word', value: word };
      continue;
    }
    if (/\d/.test(ch)) {
      let j = i + 1;
      while (j < n && /[\w.]/.test(src[j])) j += 1;
      out += src.slice(i, j);
      i = j;
      prev = { type: 'value' };
      continue;
    }
    if (/\s/.test(ch)) {
      out += ch;
      i += 1;
      continue;
    }
    if (ch === '<') {
      if (canStartJsx(prev) && !looksLikeGenericArrow(src, i)) {
        const parsed = parseJsxElement(src, i, state);
        if (parsed) {
          out += parsed.code;
          i = parsed.end;
          prev = { type: 'value' };
          continue;
        }
      }
      const op = src.startsWith('<=', i) || src.startsWith('<<', i) ? src.slice(i, i + 2) : '<';
      out += op;
      i += op.length;
      prev = { type: 'punct', value: op };
      continue;
    }
    if (ch === '=' && src[i + 1] === '>') {
      out += '=>';
      i += 2;
      prev = { type: 'punct', value: '=>' };
      continue;
    }
    if ((ch === '&' || ch === '|' || ch === '?' || ch === '=' || ch === '!') && src[i + 1] === ch) {
      let op = ch + ch;
      if ((ch === '=' || ch === '!') && src[i + 2] === '=') op += '=';
      if (ch === '?' && src[i + 2] === '?') {
        out += '?';
        i += 1;
        prev = { type: 'punct', value: '?' };
        continue;
      }
      out += op;
      i += op.length;
      prev = { type: 'punct', value: op };
      continue;
    }
    if (ch === '>' || ch === '-') {
      const next = src[i + 1];
      const op = next === ch ? ch + ch : next === '=' ? `${ch}=` : ch;
      out += op;
      i += op.length;
      prev = { type: 'punct', value: op };
      continue;
    }
    out += ch;
    i += 1;
    prev = { type: 'punct', value: ch };
  }
  return out;
}

export function transformTsx(source, filePath = 'module.tsx') {
  const state = { used: false, filePath };
  const code = transformCode(source, state);
  if (!state.used) return source;
  const shebangEnd = code.startsWith('#!') ? code.indexOf('\n') : -1;
  if (shebangEnd >= 0) {
    return `${code.slice(0, shebangEnd + 1)}${HELPER_IMPORT}${code.slice(shebangEnd + 1)}`;
  }
  return `${HELPER_IMPORT}${code}`;
}