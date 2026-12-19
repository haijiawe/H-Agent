// A small terminal buffer for the browser-side persistent PTY.
//
// It is deliberately not a full VT emulator: it covers the control sequences a
// normal command-line shell and its readline produce (CR, LF, backspace, tab,
// erase-line/display, cursor movement, cursor visibility) and drops colour and
// title sequences. Full-screen TUIs still receive every keystroke and redraw
// through these same cursor operations, but the visual result is line-oriented,
// which is what the dock panel is for.

export interface PtySnapshot {
  lines: string[];
  cursorRow: number;
  cursorCol: number;
  cursorVisible: boolean;
}

const MAX_LINES = 4000;
const MAX_LINE_CHARS = 4000;

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

export class PtyBuffer {
  private lines: string[] = [''];
  private row = 0;
  private col = 0;
  private cursorVisible = true;
  private pending = '';
  private savedRow = 0;
  private savedCol = 0;

  reset(): void {
    this.lines = [''];
    this.row = 0;
    this.col = 0;
    this.cursorVisible = true;
    this.pending = '';
    this.savedRow = 0;
    this.savedCol = 0;
  }

  snapshot(): PtySnapshot {
    return {
      lines: this.lines.slice(),
      cursorRow: this.row,
      cursorCol: this.col,
      cursorVisible: this.cursorVisible,
    };
  }

  write(text: string): void {
    if (text === '') return;
    const data = this.pending + text;
    this.pending = '';
    let index = 0;
    while (index < data.length) {
      const code = data.charCodeAt(index);
      if (code === 0x1b) {
        const consumed = this.consumeEscape(data, index);
        if (consumed === 0) {
          this.pending = data.slice(index);
          break;
        }
        index += consumed;
        continue;
      }
      if (code === 0x0d) {
        this.col = 0;
        index += 1;
        continue;
      }
      if (code === 0x0a) {
        this.newline();
        index += 1;
        continue;
      }
      if (code === 0x08) {
        this.col = Math.max(0, this.col - 1);
        index += 1;
        continue;
      }
      if (code === 0x09) {
        this.col = Math.min(MAX_LINE_CHARS, (Math.floor(this.col / 8) + 1) * 8);
        index += 1;
        continue;
      }
      if (code === 0x07) {
        index += 1;
        continue;
      }
      if (code < 0x20) {
        index += 1;
        continue;
      }
      const point = data.codePointAt(index) ?? code;
      const ch = String.fromCodePoint(point);
      this.put(ch);
      index += ch.length;
    }
  }

  private newline(): void {
    this.row += 1;
    this.col = 0;
    this.ensureRow();
  }

  private ensureRow(): void {
    this.row = Math.max(0, this.row);
    while (this.lines.length <= this.row) this.lines.push('');
    if (this.lines.length > MAX_LINES) {
      const drop = this.lines.length - MAX_LINES;
      this.lines.splice(0, drop);
      this.row = Math.max(0, this.row - drop);
    }
  }

  private current(): string {
    this.ensureRow();
    return this.lines[this.row] ?? '';
  }

  private setCurrent(line: string): void {
    this.ensureRow();
    this.lines[this.row] = line.length > MAX_LINE_CHARS ? line.slice(0, MAX_LINE_CHARS) : line;
    if (this.col > line.length) this.col = line.length;
  }

  private put(ch: string): void {
    let line = this.current();
    if (this.col >= MAX_LINE_CHARS) return;
    if (line.length < this.col) line = line + ' '.repeat(this.col - line.length);
    line = line.slice(0, this.col) + ch + line.slice(this.col + ch.length);
    this.col += ch.length;
    this.setCurrent(line);
  }

  /** Returns bytes/chars consumed, or 0 when the sequence is incomplete. */
  private consumeEscape(data: string, start: number): number {
    if (start + 1 >= data.length) return 0;
    const next = data[start + 1];
    if (next === '[') {
      let end = start + 2;
      while (end < data.length) {
        const code = data.charCodeAt(end);
        if (code >= 0x40 && code <= 0x7e) break;
        end += 1;
      }
      if (end >= data.length) return 0;
      const params = data.slice(start + 2, end);
      const final = data[end] ?? '';
      this.csi(params, final);
      return end - start + 1;
    }
    if (next === ']') {
      // OSC: title, hyperlinks. Ends with BEL or ST (ESC \).
      let end = start + 2;
      while (end < data.length) {
        if (data.charCodeAt(end) === 0x07) return end - start + 1;
        if (data.charCodeAt(end) === 0x1b && data[end + 1] === '\\') {
          return end - start + 2;
        }
        end += 1;
      }
      return 0;
    }
    if (next === '(' || next === ')' || next === '#' || next === '%') {
      if (start + 2 >= data.length) return 0;
      return 3;
    }
    if (next === '7') {
      this.savedRow = this.row;
      this.savedCol = this.col;
      return 2;
    }
    if (next === '8') {
      this.row = this.savedRow;
      this.col = this.savedCol;
      return 2;
    }
    return 2;
  }

  private csi(rawParams: string, final: string): void {
    const clean = rawParams.replace(/^[?>!]/, '');
    const parts = clean.split(';');
    const first = (fallback: number): number => {
      const parsed = Number.parseInt(parts[0] ?? '', 10);
      return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
    };
    const second = (fallback: number): number => {
      const parsed = Number.parseInt(parts[1] ?? '', 10);
      return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
    };
    switch (final) {
      case 'A':
        this.row = Math.max(0, this.row - first(1));
        this.ensureRow();
        break;
      case 'B':
        this.row = clamp(this.row + first(1), 0, Math.max(0, this.lines.length - 1));
        this.ensureRow();
        break;
      case 'C':
        this.col += first(1);
        break;
      case 'D':
        this.col = Math.max(0, this.col - first(1));
        break;
      case 'E':
        this.row += first(1);
        this.col = 0;
        this.ensureRow();
        break;
      case 'F':
        this.row = Math.max(0, this.row - first(1));
        this.col = 0;
        this.ensureRow();
        break;
      case 'G':
      case '`':
        this.col = Math.max(0, first(1) - 1);
        break;
      case 'd':
        this.row = Math.max(0, first(1) - 1);
        this.ensureRow();
        break;
      case 'H':
      case 'f':
        this.row = Math.max(0, first(1) - 1);
        this.col = Math.max(0, second(1) - 1);
        this.ensureRow();
        break;
      case 'J':
        this.eraseDisplay(Number.parseInt(parts[0] ?? '', 10));
        break;
      case 'K':
        this.eraseLine(Number.parseInt(parts[0] ?? '', 10));
        break;
      case 'L': {
        this.ensureRow();
        const count = first(1);
        const blanks = Array.from({ length: count }, () => '');
        this.lines.splice(this.row, 0, ...blanks);
        if (this.lines.length > MAX_LINES) this.lines.length = MAX_LINES;
        break;
      }
      case 'M': {
        const count = first(1);
        this.lines.splice(this.row, count);
        if (this.lines.length === 0) this.lines.push('');
        break;
      }
      case 'P': {
        const line = this.current();
        const count = first(1);
        this.setCurrent(line.slice(0, this.col) + line.slice(this.col + count));
        break;
      }
      case '@': {
        const line = this.current();
        const count = first(1);
        this.setCurrent(line.slice(0, this.col) + ' '.repeat(count) + line.slice(this.col));
        break;
      }
      case 'X': {
        const line = this.current();
        const count = first(1);
        const before = line.slice(0, this.col);
        const erased = ' '.repeat(Math.max(0, count));
        const after = line.slice(this.col + count);
        this.setCurrent((before + erased + after).trimEnd());
        break;
      }
      case 's':
        this.savedRow = this.row;
        this.savedCol = this.col;
        break;
      case 'u':
        this.row = this.savedRow;
        this.col = this.savedCol;
        this.ensureRow();
        break;
      case 'h':
        if (rawParams.startsWith('?') && rawParams.includes('25')) this.cursorVisible = true;
        break;
      case 'l':
        if (rawParams.startsWith('?') && rawParams.includes('25')) this.cursorVisible = false;
        break;
      default:
        // SGR (`m`), scroll regions, device reports and private modes are not
        // interpreted; dropping them keeps the transcript readable.
        break;
    }
  }

  private eraseLine(mode: number): void {
    const line = this.current();
    if (mode === 2) {
      this.setCurrent('');
      return;
    }
    if (mode === 1) {
      const before = ' '.repeat(Math.min(this.col, line.length));
      this.setCurrent(before + line.slice(this.col));
      return;
    }
    this.setCurrent(line.slice(0, this.col));
  }

  private eraseDisplay(mode: number): void {
    if (mode === 2 || mode === 3) {
      this.lines = [''];
      this.row = 0;
      this.col = 0;
      return;
    }
    if (mode === 1) {
      for (let index = 0; index < this.row; index += 1) this.lines[index] = '';
      this.eraseLine(1);
      return;
    }
    this.eraseLine(0);
    this.lines.splice(this.row + 1);
  }
}