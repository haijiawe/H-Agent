// 朗读文本提取与分段（对齐 DSH read-aloud 的行为）。
//
// Markdown 正文先去掉代码块、表格、块公式、图片、HTML 与脚注，保留可朗读的
// 段落/标题/列表文字；长文本按句末标点与字符上限切段，每段单独请求一次 TTS，
// 提前停止后不再请求后续段。

export interface SpeechSegment {
  seq: number;
  text: string;
  estimatedMs: number;
}

export interface SegmentSpeechOptions {
  maxCharacters?: number;
  targetMs?: number;
}

const DEFAULT_MAX_CHARACTERS = 5000;
const DEFAULT_TARGET_MS = 30_000;
const UNIT_CAP = 100;
const STRONG_MARKS = new Set(['。', '！', '？', '；', '.', '!', '?', ';', '\n']);
const WEAK_MARKS = new Set(['，', ',', '：', ':']);
const PAUSE_STRONG_MS = 300;
const PAUSE_WEAK_MS = 150;

function decodeEntities(value: string): string {
  return value
    .replace(/&nbsp;/gi, ' ')
    .replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(/&quot;/gi, '"')
    .replace(/&#0*39;/g, "'")
    .replace(/&#x0*27;/gi, "'");
}

function stripTables(source: string): string {
  const lines = source.split('\n');
  const isSeparator = (line: string): boolean => {
    const trimmed = line.trim();
    return trimmed.includes('-') && /^\|?[\s:|-]+\|[\s:|-]*$/.test(trimmed) && trimmed.includes('|');
  };
  const isRow = (line: string): boolean => {
    const trimmed = line.trim();
    const pipes = (trimmed.match(/\|/g) ?? []).length;
    return pipes >= 2 || (pipes >= 1 && (trimmed.startsWith('|') || trimmed.endsWith('|')));
  };
  const kept: string[] = [];
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index] ?? '';
    if (isSeparator(line)) {
      // 分隔行前一行是表头；表头已经在上一轮作为表格行剔除，这里兜底防漏。
      if (kept.length > 0 && isRow(kept[kept.length - 1] ?? '')) kept.pop();
      continue;
    }
    if (isRow(line)) continue;
    kept.push(line);
  }
  return kept.join('\n');
}

/** 去掉 Markdown 语法，得到适合朗读的纯文本（保留段落换行）。 */
export function speechText(markdown: string): string {
  let text = markdown.replace(/\r\n?/g, '\n');
  // 代码围栏（闭合或未闭合都整段剔除）。
  text = text.replace(/^[ \t]*(```|~~~)[^\n]*\n[\s\S]*?^[ \t]*\1[ \t]*$/gm, '\n');
  text = text.replace(/^[ \t]*(```|~~~)[\s\S]*$/gm, '\n');
  // 块公式。
  text = text.replace(/\$\$[\s\S]*?\$\$/g, ' ').replace(/\\\[[\s\S]*?\\\]/g, ' ');
  // HTML 注释、脚注定义与表格。
  text = text.replace(/<!--[\s\S]*?-->/g, ' ');
  text = text.replace(/^[ \t]*\[\^[^\]]+\]:[^\n]*$/gm, '');
  text = stripTables(text);
  const lines: string[] = [];
  for (const raw of text.split('\n')) {
    let line = raw.trim();
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(line)) continue;
    line = line
      .replace(/^#{1,6}\s+/, '')
      .replace(/^>\s?/, '')
      .replace(/^([-*+]|\d+[.)])\s+/, '')
      .replace(/^\[[ xX]\]\s+/, '');
    lines.push(line);
  }
  text = lines.join('\n');
  // 脚注引用。
  text = text.replace(/\[\^[^\]]+\]/g, '');
  // 图片与链接：图片整段剔除，链接只留可见文字。
  text = text.replace(/!\[[^\]]*\]\([^)]*\)/g, ' ');
  text = text.replace(/!\[[^\]]*\]\[[^\]]*\]/g, ' ');
  text = text.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1');
  text = text.replace(/\[([^\]]+)\]\[[^\]]*\]/g, '$1');
  // 自动链接保留地址文字，其余 HTML 标签剔除。
  text = text.replace(/<((?:https?|mailto):[^>\s]+)>/gi, '$1');
  text = text.replace(/<\/?[A-Za-z][^>]*>/g, ' ');
  // 行内代码与强调标记。
  text = text.replace(/`([^`\n]*)`/g, '$1');
  text = text.replace(/(\*\*|__)(.*?)\1/g, '$2');
  text = text.replace(/~~(.*?)~~/g, '$1');
  text = text.replace(/(^|[\s(])\*([^*\n]+)\*(?=[\s).,!?;:]|$)/g, '$1$2');
  text = text.replace(/(^|[\s(])_([^_\n]+)_(?=[\s).,!?;:]|$)/g, '$1$2');
  // 行内公式：不超过 20 个 code unit 保留字面，否则剔除。
  text = text.replace(/\$([^$\n]+)\$/g, (_match, inner: string) => (inner.length <= 20 ? inner : ' '));
  text = decodeEntities(text);
  const cleaned = text
    .split('\n')
    .map((line) => line.replace(/[ \t]+/g, ' ').trim())
    .filter((line, index, all) => line !== '' || (index > 0 && all[index - 1] !== ''));
  return cleaned.join('\n').trim();
}

function isIdeographic(char: string): boolean {
  return /[\u2e80-\u9fff\uf900-\ufaff\uac00-\ud7af]/u.test(char);
}

function unitDuration(text: string): number {
  let total = 0;
  for (const char of text) {
    if (isIdeographic(char)) total += 200;
    else if (STRONG_MARKS.has(char) || WEAK_MARKS.has(char)) total += 0;
    else if (/\s/.test(char)) total += 30;
    else total += 70;
  }
  const last = text.trimEnd().slice(-1);
  if (STRONG_MARKS.has(last)) total += PAUSE_STRONG_MS;
  else if (WEAK_MARKS.has(last)) total += PAUSE_WEAK_MS;
  return total;
}

interface SpeechUnit {
  text: string;
  durationMs: number;
}

function splitUnits(text: string, maxCharacters: number): SpeechUnit[] {
  const units: SpeechUnit[] = [];
  let buffer = '';
  const flush = () => {
    const trimmed = buffer.trim();
    if (trimmed !== '') units.push({ text: trimmed, durationMs: unitDuration(trimmed) });
    buffer = '';
  };
  for (const char of text) {
    if (buffer.length >= maxCharacters) flush();
    buffer += char;
    if (STRONG_MARKS.has(char)) {
      // 句末标点成句；紧跟的引号/括号在下方合并回前一单元。
      flush();
    } else if (buffer.length >= UNIT_CAP) {
      // 没有句末标点的长句按上限硬切，避免单个超长单元绕过时长目标。
      flush();
    }
  }
  flush();
  // 句末标点后紧跟的右引号/右括号合并到前一个单元，避免朗读停顿被拆碎。
  const merged: SpeechUnit[] = [];
  for (const unit of units) {
    if (/^[」』”’）)\]】》〉]+$/u.test(unit.text) && merged.length > 0) {
      const previous = merged[merged.length - 1]!;
      previous.text += unit.text;
      previous.durationMs = unitDuration(previous.text);
    } else {
      merged.push({ ...unit });
    }
  }
  return merged;
}

function joinSeparator(previous: string, next: string): string {
  return /[A-Za-z0-9.!?;:,]$/.test(previous) && /^[A-Za-z0-9]/.test(next) ? ' ' : '';
}

/** 把朗读文本切成多个 TTS 段；段内不超字符上限，估算时长不超 targetMs。 */
export function segmentSpeech(text: string, options: SegmentSpeechOptions = {}): SpeechSegment[] {
  const maxCharacters = Math.max(1, Math.floor(options.maxCharacters ?? DEFAULT_MAX_CHARACTERS));
  const targetMs = Math.max(1_000, options.targetMs ?? DEFAULT_TARGET_MS);
  const units = splitUnits(text.trim(), maxCharacters);
  const segments: SpeechSegment[] = [];
  let current: string[] = [];
  let currentChars = 0;
  let currentMs = 0;
  const flush = () => {
    const joined = current.join('').trim();
    if (joined !== '') {
      segments.push({ seq: segments.length, text: joined, estimatedMs: currentMs });
    }
    current = [];
    currentChars = 0;
    currentMs = 0;
  };
  for (const unit of units) {
    // 单个单元本身可能因为标点缺失而超上限（极端情况）；硬切兜底。
    if (unit.text.length > maxCharacters) {
      if (current.length > 0) flush();
      let rest = unit.text;
      while (rest.length > 0) {
        const chunk = rest.slice(0, maxCharacters);
        rest = rest.slice(maxCharacters);
        current.push(chunk);
        currentChars = chunk.length;
        currentMs = unitDuration(chunk);
        flush();
      }
      continue;
    }
    const previous = current.length > 0 ? current[current.length - 1] ?? '' : '';
    const addition = previous === '' ? unit.text : `${joinSeparator(previous, unit.text)}${unit.text}`;
    const nextChars = currentChars + addition.length;
    const nextMs = currentMs + unit.durationMs;
    if (current.length > 0 && (nextChars > maxCharacters || nextMs > targetMs)) flush();
    const afterFlushPrevious = current.length > 0 ? current[current.length - 1] ?? '' : '';
    const nextAddition = afterFlushPrevious === ''
      ? unit.text
      : `${joinSeparator(afterFlushPrevious, unit.text)}${unit.text}`;
    current.push(nextAddition);
    currentChars += nextAddition.length;
    currentMs += unit.durationMs;
  }
  flush();
  if (segments.length === 0 && text.trim() !== '') {
    const trimmed = text.trim().slice(0, maxCharacters);
    return [{ seq: 0, text: trimmed, estimatedMs: unitDuration(trimmed) }];
  }
  return segments;
}