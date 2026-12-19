// The projection and its generic fallback. events-v1.md §6 requires an old
// reader to survive a new event type: an unknown `future/thing` must render as
// itself, never vanish and never throw.
import { describe, expect, it } from 'vitest';
import type { EventEnvelope } from '../../api/core/events';
import {
  RowAccumulator,
  blockHiding,
  blocksFromScan,
  collectBlocks,
  compressedBlocks,
  emptyBlockScan,
  projectRows,
  rowFromEvent,
  rowVisibleAtDetail,
  rowsForDetail,
} from './rows';
import { interact, mount } from '../../test/render';
import { TranscriptRow } from '../../components/transcript/TranscriptRow';

function envelope(overrides: Partial<EventEnvelope> & { type: string }): EventEnvelope {
  return {
    v: 1,
    seq: 1,
    id: 'evt-1',
    ts: 1_700_000_000_000,
    session: 'sess-1',
    ...overrides,
  };
}

describe('rowFromEvent', () => {
  it('turns a user message into a user row', () => {
    const row = rowFromEvent(envelope({ type: 'user/message', seq: 3, payload: { text: 'hello' } }));
    expect(row).toMatchObject({ kind: 'user', seq: 3, text: 'hello' });
  });

  it('keeps the structured attachment refs, not just their labels', () => {
    const row = rowFromEvent(
      envelope({
        type: 'user/message',
        seq: 4,
        payload: {
          text: 'see screenshots',
          attachments: [
            { kind: 'image', id: 'a'.repeat(32), name: 'shot.png', bytes: 2048, mediaType: 'image/png' },
            { kind: 'file', path: 'src/app.ts', bytes: 12 },
          ],
        },
      }),
    );
    if (row === null || row.kind !== 'user') throw new Error('expected a user row');
    expect(row.attachmentItems).toEqual([
      { kind: 'image', id: 'a'.repeat(32), name: 'shot.png', bytes: 2048, mediaType: 'image/png' },
      { kind: 'file', path: 'src/app.ts', bytes: 12 },
    ]);
    expect(row.attachmentLabels).toEqual(['shot.png (2.0 KB)', 'src/app.ts (12 B)']);
  });

  it('turns an assistant message into an assistant row', () => {
    const row = rowFromEvent(
      envelope({ type: 'assistant/message', seq: 4, payload: { text: 'hi there', stopReason: 'end_turn' } }),
    );
    expect(row).toMatchObject({ kind: 'assistant', text: 'hi there', streaming: false });
  });

  it('turns a tool call into a running tool row and a result into the finished one', () => {
    const call = rowFromEvent(
      envelope({
        type: 'tool/call',
        seq: 5,
        payload: { callId: 'c1', tool: 'read_file', args: { path: 'a.txt' } },
      }),
    );
    expect(call).toMatchObject({ kind: 'tool', key: 'tool:c1', done: false, tool: 'read_file' });

    const result = rowFromEvent(
      envelope({
        type: 'tool/result',
        seq: 6,
        payload: { callId: 'c1', ok: false, output: 'boom', code: 'tool_failed', truncated: false },
      }),
    );
    expect(result).toMatchObject({ kind: 'tool', key: 'tool:c1', done: true, ok: false, errorCode: 'tool_failed' });
  });

  it('renders an unknown event type generically instead of dropping it', () => {
    const row = rowFromEvent(
      envelope({ type: 'future/thing', seq: 9, payload: { anything: [1, 2, 3] } }),
    );
    expect(row).toMatchObject({ kind: 'event', type: 'future/thing', seq: 9, folded: true });
    if (row === null || row.kind !== 'event') throw new Error('expected an event row');
    expect(row.payload).toEqual({ anything: [1, 2, 3] });
  });

  it('keeps an unknown event with no payload', () => {
    const row = rowFromEvent(envelope({ type: 'future/thing', seq: 10 }));
    expect(row).toMatchObject({ kind: 'event', payload: undefined });
  });
});

describe('unknown events through the transcript', () => {
  it('renders the type of an event it has no view for, and its payload on demand', () => {
    const rows = projectRows(
      [
        envelope({ type: 'user/message', seq: 1, payload: { text: 'hello' } }),
        envelope({ type: 'future/thing', seq: 2, payload: { why: 'a newer server wrote this' } }),
      ],
      [],
    );
    const unknown = rows.find((row) => row.kind === 'event');
    if (unknown === undefined) throw new Error('unknown event row is missing');
    const view = mount(<TranscriptRow row={unknown} />);
    expect(view.container.textContent).toContain('future/thing');
    // Folded by default: the row is visible, the payload is one click away.
    expect(view.container.textContent).not.toContain('a newer server wrote this');
    const button = view.container.querySelector('.link-button');
    interact(() => button?.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    expect(view.container.textContent).toContain('a newer server wrote this');
    view.unmount();
  });
});

describe('RowAccumulator', () => {
  it('merges a tool result into the call row by callId, keeping one card', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(
      envelope({
        type: 'tool/call',
        seq: 1,
        ts: 1_700_000_000_000,
        payload: { callId: 'c1', tool: 'shell', args: { cmd: 'ls' } },
      }),
    );
    accumulator.push(
      envelope({
        type: 'tool/result',
        seq: 2,
        ts: 1_700_000_000_250,
        payload: { callId: 'c1', ok: true, output: 'a.txt' },
      }),
    );
    const rows = accumulator.rows;
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      kind: 'tool',
      callId: 'c1',
      done: true,
      ok: true,
      output: 'a.txt',
      durationMs: 250,
    });
  });

  it('keeps the call arguments and prefers the tool-reported duration', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(
      envelope({
        type: 'tool/call',
        seq: 1,
        ts: 1_700_000_000_000,
        payload: { callId: 'c1', tool: 'fs_read', args: { path: 'a.ts' } },
      }),
    );
    accumulator.push(
      envelope({
        type: 'tool/result',
        seq: 2,
        ts: 1_700_000_000_001,
        payload: {
          callId: 'c1',
          tool: 'fs_read',
          ok: true,
          output: 'const a = 1',
          meta: { durationMs: 42 },
        },
      }),
    );
    expect(accumulator.rows[0]).toMatchObject({
      kind: 'tool',
      callId: 'c1',
      args: { path: 'a.ts' },
      output: 'const a = 1',
      durationMs: 42,
    });
  });

  it('keeps row keys stable when a row is updated', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(envelope({ type: 'tool/call', seq: 1, payload: { callId: 'c1', tool: 'shell' } }));
    const before = accumulator.rowKeys();
    accumulator.push(envelope({ type: 'tool/result', seq: 2, payload: { callId: 'c1', ok: true } }));
    expect(accumulator.rowKeys()).toEqual(before);
  });

  it('appends advisory deltas after the events that back them', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(envelope({ type: 'assistant/message', seq: 1, payload: { text: 'partial' } }));
    accumulator.setDeltas([{ key: '1:1', turn: 1, step: 1, seq: 2, text: 'more', reasoning: '' }]);
    expect(accumulator.rows.map((row) => row.kind)).toEqual(['assistant', 'assistant']);
    accumulator.setDeltas([]);
    expect(accumulator.rows).toHaveLength(1);
  });

  it('merges terminal/end into the unfinished run with the same command and cwd', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(
      envelope({ type: 'terminal/run', seq: 1, payload: { command: 'npm test', cwd: 'D:/h/web' } }),
    );
    accumulator.push(
      envelope({
        type: 'terminal/end',
        seq: 2,
        payload: {
          command: 'npm test',
          cwd: 'D:/h/web',
          exitCode: 0,
          durationMs: 1200,
          stdoutTail: '822 passed\n',
        },
      }),
    );
    expect(accumulator.rows).toHaveLength(1);
    expect(accumulator.rows[0]).toMatchObject({
      kind: 'terminal',
      command: 'npm test',
      done: true,
      exitCode: 0,
      durationMs: 1200,
      stdoutTail: '822 passed\n',
    });
  });

  it('does not merge a terminal/end into an already finished command', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(
      envelope({ type: 'terminal/run', seq: 1, payload: { command: 'pwd', cwd: 'D:/h' } }),
    );
    accumulator.push(
      envelope({ type: 'terminal/end', seq: 2, payload: { command: 'pwd', cwd: 'D:/h', exitCode: 0 } }),
    );
    accumulator.push(
      envelope({ type: 'terminal/end', seq: 3, payload: { command: 'pwd', cwd: 'D:/h', exitCode: 1 } }),
    );
    expect(accumulator.rows.map((row) => (row.kind === 'terminal' ? row.exitCode : undefined))).toEqual([0, 1]);
  });

  it('projects request/context as metadata, never as a fabricated prompt body', () => {
    const row = rowFromEvent(
      envelope({
        type: 'request/context',
        seq: 7,
        payload: {
          provider: 'openai-compatible',
          model: 'demo-model',
          messages: 12,
          tools: 7,
          toolsBytes: 2048,
          systemBytes: 4096,
          systemFingerprint: 'abcdef0123456789',
        },
      }),
    );
    expect(row).toMatchObject({
      kind: 'context',
      provider: 'openai-compatible',
      model: 'demo-model',
      messages: 12,
      tools: 7,
      toolsBytes: 2048,
      systemBytes: 4096,
      systemFingerprint: 'abcdef0123456789',
    });
    expect(row).not.toHaveProperty('text');
  });

  it('carries the cache policy members through and leaves absent ones absent', () => {
    const declared = rowFromEvent(
      envelope({
        type: 'request/context',
        seq: 8,
        payload: {
          provider: '127.0.0.1:3425',
          cacheMode: 'automatic',
          cacheScope: 'shared',
          cacheRewrite: false,
          toolsFingerprint: 'f00d',
          pruned: 1,
          prunedBytes: 128,
          pruneBlocked: true,
        },
      }),
    );
    expect(declared).toMatchObject({
      kind: 'context',
      cacheMode: 'automatic',
      cacheScope: 'shared',
      cacheRewrite: false,
      toolsFingerprint: 'f00d',
      pruned: 1,
      prunedBytes: 128,
      pruneBlocked: true,
    });
    // 旧日志没有这些成员：行里也不该凭空出现（false 和「没写」是两件事）。
    const old = rowFromEvent(
      envelope({ type: 'request/context', seq: 9, payload: { model: 'demo-model' } }),
    );
    expect(old).not.toHaveProperty('cacheMode');
    expect(old).not.toHaveProperty('cacheRewrite');
    expect(old).not.toHaveProperty('pruneBlocked');
    expect(old).not.toHaveProperty('toolsBytes');
  });

  it('joins session/start.system into later request/context rows instead of inventing a body', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(envelope({
      type: 'session/start',
      seq: 1,
      payload: {
        system: 'You are H.',
        systemTruncated: true,
      },
    }));
    accumulator.push(envelope({
      type: 'request/context',
      seq: 2,
      payload: { model: 'demo-model', systemBytes: 14, systemFingerprint: 'f' },
    }));
    const context = accumulator.rows.find((row) => row.kind === 'context');
    expect(context).toMatchObject({
      kind: 'context',
      systemText: 'You are H.',
      systemTruncated: true,
    });
  });

  it('joins session/system into later request/context rows when HTTP created the start row', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(envelope({ type: 'session/start', seq: 1, payload: { startedBy: 'api' } }));
    accumulator.push(envelope({
      type: 'session/system',
      seq: 2,
      payload: { system: 'You are the resident pack.', systemBytes: 24, systemTruncated: false },
    }));
    accumulator.push(envelope({
      type: 'request/context',
      seq: 3,
      payload: { model: 'demo-model', systemBytes: 24, systemFingerprint: 'f' },
    }));
    const contexts = accumulator.rows.filter((row) => row.kind === 'context');
    expect(contexts).toHaveLength(1);
    expect(contexts[0]).toMatchObject({
      kind: 'context',
      systemText: 'You are the resident pack.',
      systemTruncated: false,
    });
    expect(accumulator.rows.some((row) => row.kind === 'event' && row.type === 'session/system')).toBe(false);
  });

  it('projects command/run as a command node, not as a user message', () => {
    const row = rowFromEvent(envelope({
      type: 'command/run',
      seq: 4,
      payload: { command: '/plan', name: 'plan', outcome: 'handled' },
    }));
    if (row === null || row.kind !== 'command') throw new Error('expected a command row');
    expect(row).toMatchObject({
      kind: 'command',
      command: '/plan',
      name: 'plan',
      outcome: 'handled',
    });
    const view = mount(<TranscriptRow row={row} />);
    expect(view.container.querySelector('.row-command')).not.toBeNull();
    expect(view.container.textContent).toContain('/plan');
    view.unmount();
  });

  it('projects progress/update as a note row, dropping a percent it cannot read', () => {
    const row = rowFromEvent(envelope({
      type: 'progress/update',
      seq: 5,
      payload: { text: 'running the suite', percent: 40 },
    }));
    if (row === null || row.kind !== 'progress') throw new Error('expected a progress row');
    expect(row).toMatchObject({ kind: 'progress', text: 'running the suite', percent: 40 });

    const wild = rowFromEvent(envelope({
      type: 'progress/update',
      seq: 6,
      payload: { text: 'running the suite', percent: 140 },
    }));
    if (wild === null || wild.kind !== 'progress') throw new Error('expected a progress row');
    expect(wild.percent).toBeUndefined();

    const empty = rowFromEvent(
      envelope({ type: 'progress/update', seq: 7, payload: { text: '   ' } }),
    );
    expect(empty).toBeNull();
  });

  it('draws a progress row as its own line, not as a message', () => {
    const row = rowFromEvent(envelope({
      type: 'progress/update',
      seq: 8,
      payload: { text: 'halfway', percent: 50 },
    }));
    if (row === null || row.kind !== 'progress') throw new Error('expected a progress row');
    const view = mount(<TranscriptRow row={row} />);
    const line = view.container.querySelector('[data-progress]');
    expect(line).not.toBeNull();
    expect(line?.textContent).toContain('50%');
    expect(line?.textContent).toContain('halfway');
    view.unmount();
  });

  it('folds a compaction error and end into one bracket row', () => {
    const accumulator = new RowAccumulator();
    accumulator.push(envelope({ type: 'compaction/start', seq: 10, payload: { from: 3, to: 9 } }));
    accumulator.push(
      envelope({ type: 'compaction/summary-error', seq: 11, payload: { reason: 'empty', message: 'no text' } }),
    );
    accumulator.push(envelope({ type: 'compaction/end', seq: 12, payload: { ok: false, reason: 'empty' } }));
    expect(accumulator.rows).toHaveLength(1);
    expect(accumulator.rows[0]).toMatchObject({
      kind: 'compaction',
      compactionPhase: 'end',
      ok: false,
      reason: 'empty',
      message: 'no text',
      from: 3,
      to: 9,
    });
  });

  it('keeps failed compaction brackets in standard and hides a successful pair behind its summary', () => {
    const failed = rowFromEvent(
      envelope({ type: 'compaction/end', seq: 4, payload: { ok: false, reason: 'error' } }),
    );
    const succeeded = rowFromEvent(envelope({ type: 'compaction/end', seq: 5, payload: { ok: true } }));
    if (failed === null || succeeded === null) throw new Error('expected compaction rows');
    expect(rowVisibleAtDetail(failed, 'standard')).toBe(true);
    expect(rowVisibleAtDetail(succeeded, 'standard')).toBe(false);
    expect(rowVisibleAtDetail(succeeded, 'verbose')).toBe(true);
  });
});

// `context/compressed` (§4.0.3): the model was sent `summary` instead of the
// records in seq `from..to`. The transcript must show both halves of that — the
// note, and which rows it took away — and it must never lose the event, however
// odd the payload is (§4: payload schemas are descriptive, not enforced).
describe('context/compressed rows', () => {
  const BLOCK = '0123456789abcdef0123456789abcdef';

  function block(seq: number, payload: unknown): EventEnvelope {
    return envelope({ type: 'context/compressed', seq, payload });
  }

  function messages(seqs: readonly number[]): EventEnvelope[] {
    return seqs.map((seq) => envelope({ type: 'user/message', seq, payload: { text: `m${String(seq)}` } }));
  }

  it('renders a well-formed block as a note naming the hidden range', () => {
    const row = rowFromEvent(
      block(41, { blockId: BLOCK, from: 12, to: 40, summary: 'a summary the model wrote', messages: 29 }),
    );
    if (row === null || row.kind !== 'compressed') throw new Error('expected a compressed row');
    expect(row).toMatchObject({
      kind: 'compressed',
      blockId: BLOCK,
      from: 12,
      to: 40,
      summary: 'a summary the model wrote',
      messages: 29,
      incomplete: false,
    });
    expect(row.problem).toBeUndefined();

    const view = mount(<TranscriptRow row={row} />);
    expect(view.container.textContent).toContain('摘要已替换 序号 12..40（29 条记录）');
    expect(view.container.querySelector('.row-compressed')).not.toBeNull();
    expect(view.container.querySelector('.row-compressed-incomplete')).toBeNull();
    view.unmount();
  });

  it('counts the range itself when the payload carries no message count', () => {
    const row = rowFromEvent(block(41, { blockId: BLOCK, from: 12, to: 40, summary: 's' }));
    if (row === null || row.kind !== 'compressed') throw new Error('expected a compressed row');
    expect(row.messages).toBeUndefined();
    const view = mount(<TranscriptRow row={row} />);
    expect(view.container.textContent).toContain('摘要已替换 序号 12..40（29 条记录）');
    view.unmount();
  });

  it('shows a block with no summary as an incomplete note instead of dropping it', () => {
    const row = rowFromEvent(block(41, { blockId: BLOCK, from: 12, to: 40, messages: 29 }));
    if (row === null || row.kind !== 'compressed') throw new Error('expected a compressed row');
    expect(row).toMatchObject({ kind: 'compressed', incomplete: true, summary: '' });
    expect(row.problem).toContain('no summary');

    const view = mount(<TranscriptRow row={row} />);
    expect(view.container.textContent).toContain('缺少摘要 序号 12..40（29 条记录）');
    expect(view.container.textContent).toContain('不完整');
    expect(view.container.querySelector('.row-compressed-incomplete')).not.toBeNull();
    view.unmount();
  });

  it('keeps a nonsense range on screen: from after to is incomplete, not fatal', () => {
    const row = rowFromEvent(block(41, { blockId: BLOCK, from: 40, to: 12, summary: 's' }));
    if (row === null || row.kind !== 'compressed') throw new Error('expected a compressed row');
    expect(row).toMatchObject({ kind: 'compressed', from: 40, to: 12, incomplete: true });
    expect(row.problem).toContain('from is after to');

    // A range that cannot be read cannot hide anything: it is a note, not a block.
    expect(compressedBlocks([block(41, { blockId: BLOCK, from: 40, to: 12, summary: 's' })])).toEqual([]);
  });

  it('survives a payload that is not even an object', () => {
    const rows = projectRows([
      envelope({ type: 'user/message', seq: 1, payload: { text: 'hello' } }),
      block(2, 'not-an-object'),
    ]);
    expect(rows.map((row) => row.kind)).toEqual(['user', 'compressed']);
    const note = rows[1];
    if (note === undefined || note.kind !== 'compressed') throw new Error('expected a compressed row');
    expect(note.incomplete).toBe(true);
    expect(note.problem).toContain('no blockId');
    expect(note.problem).toContain('no from seq');
    expect(note.problem).toContain('no to seq');
  });

  it('marks the rows inside the range folded, boundary seqs included', () => {
    const events = messages([1, 2, 3, 4, 5]);
    events.push(block(6, { blockId: BLOCK, from: 2, to: 4, summary: 'a summary' }));
    expect(projectRows(events).map((row) => row.foldedBy ?? null)).toEqual([
      null,
      BLOCK,
      BLOCK,
      BLOCK,
      null,
      null,
    ]);
  });

  it('marks nothing when the log wrote no block', () => {
    const events = messages([1, 2, 3]);
    expect(compressedBlocks(events)).toEqual([]);
    expect(projectRows(events).map((row) => row.foldedBy ?? null)).toEqual([null, null, null]);
  });

  it('does not mark the note with its own range', () => {
    // A block event whose seq falls inside its own range cannot be built by a
    // conforming writer (§4.0.3: the range is closed before the block is
    // written), but a reader must not draw a note that hides itself either.
    const events = messages([1, 2, 4, 5]);
    events.splice(2, 0, block(3, { blockId: BLOCK, from: 1, to: 5, summary: 'a summary' }));
    expect(projectRows(events).map((row) => row.foldedBy ?? null)).toEqual([
      BLOCK,
      BLOCK,
      null,
      BLOCK,
      BLOCK,
    ]);
  });

  it('marks rows that arrive later when a block runs past the last seq seen', () => {
    // `to` past the newest seq is not an error: the writer covered records this
    // window has not been sent. The range is kept as written and re-applied, so
    // seqs that arrive later are marked too instead of looking sent.
    const early = messages([1, 2, 3]);
    early.push(block(4, { blockId: BLOCK, from: 2, to: 9, summary: 'a summary' }));
    const blocksBefore = compressedBlocks(early);
    expect(blocksBefore).toHaveLength(1);
    expect(blocksBefore[0]?.toBeyondHead).toBe(true);

    const accumulator = new RowAccumulator();
    for (const event of early) accumulator.push(event);
    accumulator.setBlocks(blocksBefore);
    expect(accumulator.rows.map((row) => row.foldedBy ?? null)).toEqual([null, BLOCK, BLOCK, null]);

    for (const event of messages([5, 6])) accumulator.push(event);
    const blocksAfter = compressedBlocks([...early, ...messages([5, 6])]);
    expect(blocksAfter[0]?.toBeyondHead).toBe(true);
    accumulator.setBlocks(blocksAfter);
    expect(accumulator.rows.map((row) => row.foldedBy ?? null)).toEqual([
      null,
      BLOCK,
      BLOCK,
      null,
      BLOCK,
      BLOCK,
    ]);
  });

  it('does not move rows or keys when only the fold marks change', () => {
    const accumulator = new RowAccumulator();
    for (const event of messages([1, 2, 3])) accumulator.push(event);
    // A copy: `rows` hands back the internal array, and the fold pass rewrites
    // entries in place, so the snapshot has to be taken before it runs.
    const keys = accumulator.rowKeys();
    const before = [...accumulator.rows];
    accumulator.setBlocks(compressedBlocks([block(4, { blockId: BLOCK, from: 2, to: 3, summary: 's' })]));
    const after = accumulator.rows;
    expect(accumulator.rowKeys()).toEqual(keys);
    // Only the marked row is a new object: the untouched ones keep their identity,
    // so a memoized row view does not re-render when a block lands elsewhere.
    expect(after).toHaveLength(before.length);
    expect(after[0]).toBe(before[0]);
    expect(after[1]).not.toBe(before[1]);
    expect(after[1]?.foldedBy).toBe(BLOCK);
    expect(after[2]?.foldedBy).toBe(BLOCK);
  });

  it('finds the block hiding a seq by bisection, and nothing outside a range', () => {
    const blocks = compressedBlocks([
      block(11, { blockId: 'a'.repeat(32), from: 1, to: 5, summary: 's' }),
      block(12, { blockId: 'b'.repeat(32), from: 6, to: 9, summary: 's' }),
    ]);
    expect(blocks.map((entry) => entry.from)).toEqual([1, 6]);
    expect(blockHiding(0, blocks)).toBeUndefined();
    expect(blockHiding(1, blocks)?.blockId).toBe('a'.repeat(32));
    expect(blockHiding(5, blocks)?.blockId).toBe('a'.repeat(32));
    expect(blockHiding(6, blocks)?.blockId).toBe('b'.repeat(32));
    expect(blockHiding(9, blocks)?.blockId).toBe('b'.repeat(32));
    expect(blockHiding(10, blocks)).toBeUndefined();
  });

  it('collects the same blocks as a full walk when fed the log in pieces', () => {
    // The store walks once per animation frame over a log that only grows, so
    // the walk keeps its place. This is the property that makes that safe: any
    // chunking of the same events must give the same blocks as one full pass.
    const all = [
      ...messages([1, 2, 3]),
      block(4, { blockId: 'a'.repeat(32), from: 1, to: 3, summary: 'first' }),
      ...messages([5, 6]),
      block(7, { blockId: 'b'.repeat(32), from: 5, to: 6, summary: 'second', messages: 2 }),
    ];
    let scan = emptyBlockScan();
    for (const event of all) {
      // One event per "frame": the increment has to be exactly the full result.
      scan = collectBlocks(scan, [...all.slice(0, all.indexOf(event) + 1)]);
    }
    expect(blocksFromScan(scan)).toEqual(compressedBlocks(all));
  });

  it('re-judges toBeyondHead when the head grows, instead of caching the verdict', () => {
    const early = messages([1, 2, 3]);
    early.push(block(4, { blockId: BLOCK, from: 2, to: 9, summary: 'a summary' }));
    const scan = collectBlocks(emptyBlockScan(), early);
    expect(blocksFromScan(scan).map((entry) => entry.toBeyondHead)).toEqual([true]);

    // The seqs the block covered arrive later: the range is no longer open.
    const grown = collectBlocks(scan, [...early, ...messages([5, 6, 7, 8, 9])]);
    expect(blocksFromScan(grown).map((entry) => entry.toBeyondHead)).toEqual([false]);
    expect(blocksFromScan(grown)).toEqual(compressedBlocks([...early, ...messages([5, 6, 7, 8, 9])]));
  });

  it('starts over when it is handed an event array shorter than the one it walked', () => {
    // The stream machine only ever appends, but a scan that assumed that
    // forever would silently keep blocks from a log this reader no longer has.
    const long = [...messages([1, 2, 3]), block(4, { blockId: BLOCK, from: 1, to: 2, summary: 's' })];
    const scan = collectBlocks(emptyBlockScan(), long);
    expect(scan.ranges).toHaveLength(1);
    const fresh = collectBlocks(scan, messages([1, 2]));
    expect(fresh.ranges).toEqual([]);
    expect(fresh.scanned).toBe(2);
  });
});

// ---------------------------------------------------------------------------
// 按过程档位过滤
//
// 这一层是纯函数：给定 rows 与 rowKeys，回答「这一档画哪些、它们的 key 是什么」。
// 关键是**不丢数据、不改 key**——所以这里既断言被留下的行，也断言被收起的行仍在
// 输入里、且留下的行拿到的是同一批 key 字符串。
// ---------------------------------------------------------------------------

describe('rowsForDetail', () => {
  function detailLog(): EventEnvelope[] {
    return [
      envelope({ seq: 1, type: 'user/message', payload: { text: 'hi' } }),
      envelope({ seq: 2, type: 'step/start', payload: { step: 1 } }),
      envelope({ seq: 3, type: 'tool/call', payload: { callId: 'c1', tool: 'read', args: {} } }),
      envelope({ seq: 4, type: 'turn/end', payload: {} }),
      envelope({ seq: 5, type: 'compaction/summary', payload: { summary: 's' } }),
    ];
  }

  function detailRows(): {
    rows: ReturnType<RowAccumulator['rows']['slice']>;
    rowKeys: string[];
  } {
    const accumulator = new RowAccumulator();
    for (const event of detailLog()) accumulator.push(event);
    return { rows: accumulator.rows, rowKeys: accumulator.rowKeys() };
  }

  it('每个 kind 在三档下的可见性是固定的', () => {
    const { rows } = detailRows();
    const byKind = (kind: string) => rows.filter((row) => row.kind === kind);
    const visible = (kind: string, detail: 'brief' | 'standard' | 'verbose') =>
      byKind(kind).map((row) => rowVisibleAtDetail(row, detail));

    expect(visible('user', 'brief')).toEqual([true]);
    expect(visible('tool', 'brief')).toEqual([false]);
    expect(visible('turn', 'brief')).toEqual([false]);
    expect(visible('summary', 'brief')).toEqual([false]);
    expect(visible('event', 'brief')).toEqual([false]);

    // standard：工具与轮结束页脚进来，event 与 summary 仍然收起。
    expect(visible('tool', 'standard')).toEqual([true]);
    expect(visible('turn', 'standard')).toEqual([true]);
    expect(visible('event', 'standard')).toEqual([false]);
    expect(visible('summary', 'standard')).toEqual([false]);

    // verbose：一样不留，未知事件也必须看得见（法则 2）。
    expect(rows.every((row) => rowVisibleAtDetail(row, 'verbose'))).toBe(true);
  });

  it('verbose 原样返回，键就是输入的那一批字符串', () => {
    const { rows, rowKeys } = detailRows();
    const result = rowsForDetail(rows, rowKeys, 'verbose');

    expect(result.rows).toEqual(rows);
    // 同一个对象，而不是内容相等的副本：这一步不该重建任何行。
    expect(result.rows[0]).toBe(rows[0]);
    expect(result.rowKeys).toEqual(rowKeys);
    expect(result.rowKeys[0]).toBe(rowKeys[0]);
  });

  it('standard 收起 event 与 summary，留下的行 key 不变', () => {
    const { rows, rowKeys } = detailRows();
    const result = rowsForDetail(rows, rowKeys, 'standard');

    expect(result.rows.map((row) => row.kind)).toEqual(['user', 'tool', 'turn']);
    expect(result.rowKeys).toEqual(['evt:1', 'tool:c1', 'evt:4']);
    // 逐字符相同的字符串对象：虚拟化器按 key 认行，换档不能让同一行换名字。
    expect(result.rowKeys[0]).toBe(rowKeys[0]);
    expect(result.rowKeys[1]).toBe(rowKeys[2]);
    expect(result.rowKeys[2]).toBe(rowKeys[3]);
    // 输入没被改：收起的行还在 rows 里，切回去就能全看见。
    expect(rows).toHaveLength(5);
    expect(rowKeys).toHaveLength(5);
  });

  it('brief 只留正文，且和 standard 用同一批 key', () => {
    const { rows, rowKeys } = detailRows();
    const brief = rowsForDetail(rows, rowKeys, 'brief');
    const standard = rowsForDetail(rows, rowKeys, 'standard');

    expect(brief.rows.map((row) => row.kind)).toEqual(['user']);
    expect(brief.rowKeys).toEqual(['evt:1']);
    expect(brief.rowKeys[0]).toBe(standard.rowKeys[0]);
  });

  it('输入缺 key 时退回 row.key，仍然一一对应', () => {
    const { rows } = detailRows();
    const result = rowsForDetail(rows, [], 'verbose');

    expect(result.rowKeys).toEqual(rows.map((row) => row.key));
    expect(result.rowKeys).toHaveLength(result.rows.length);
  });
});
// events-v1.md §4.0.15：思考文本与用量拆分是 payload 上的两个可选成员。
// 缺省不是零——没报输入数就不该出现 uncachedInputTokens；空的思考不出一行。
describe('assistant/message 的思考与用量拆分', () => {
  it('reasoning 原样落到行上，且不并进 text', () => {
    const row = rowFromEvent(envelope({ type: 'assistant/message', payload: { text: '答案', reasoning: '先想一想' } }));
    if (row === null || row.kind !== 'assistant') throw new Error('expected assistant row');
    expect(row.reasoning).toBe('先想一想');
    expect(row.text).toBe('答案');
  });

  it('空白思考当作没有：不留下一个空的披露', () => {
    const row = rowFromEvent(envelope({ type: 'assistant/message', payload: { text: '答案', reasoning: '   ' } }));
    if (row === null || row.kind !== 'assistant') throw new Error('expected assistant row');
    expect(row.reasoning).toBeUndefined();
  });

  it('uncachedInputTokens 进用量；没报就不出现（零只在是事实时写）', () => {
    const withSplit = rowFromEvent(envelope({
      type: 'assistant/message',
      payload: { text: 'a', usage: { inputTokens: 100, uncachedInputTokens: 60, cacheReadTokens: 40 } },
    }));
    if (withSplit === null || withSplit.kind !== 'assistant') throw new Error('expected assistant row');
    expect(withSplit.usage).toEqual({ inputTokens: 100, uncachedInputTokens: 60, cacheReadTokens: 40 });

    const allCached = rowFromEvent(envelope({
      type: 'assistant/message',
      payload: { text: 'a', usage: { inputTokens: 40, uncachedInputTokens: 0, cacheReadTokens: 40 } },
    }));
    if (allCached === null || allCached.kind !== 'assistant') throw new Error('expected assistant row');
    expect(allCached.usage?.uncachedInputTokens).toBe(0);

    const silent = rowFromEvent(envelope({ type: 'assistant/message', payload: { text: 'a', usage: { outputTokens: 3 } } }));
    if (silent === null || silent.kind !== 'assistant') throw new Error('expected assistant row');
    expect(silent.usage).toEqual({ outputTokens: 3 });
  });

  it('interrupted 只接受布尔 true，缺省时留空', () => {
    const interrupted = rowFromEvent(envelope({
      type: 'assistant/message',
      payload: { text: 'a', partial: true, interrupted: true },
    }));
    if (interrupted === null || interrupted.kind !== 'assistant') throw new Error('expected assistant row');
    expect(interrupted.interrupted).toBe(true);
    expect(interrupted.partial).toBe(true);

    const missing = rowFromEvent(envelope({ type: 'assistant/message', payload: { text: 'a' } }));
    if (missing === null || missing.kind !== 'assistant') throw new Error('expected assistant row');
    expect(missing.interrupted).toBeUndefined();
  });

  it('firstTokenMs 只接受有限非负数；缺席时留空', () => {
    const timed = rowFromEvent(envelope({
      type: 'assistant/message',
      payload: { text: 'a', durationMs: 900, firstTokenMs: 250 },
    }));
    if (timed === null || timed.kind !== 'assistant') throw new Error('expected assistant row');
    expect(timed.firstTokenMs).toBe(250);

    for (const bad of [-1, '250', Number.NaN, Number.POSITIVE_INFINITY]) {
      const row = rowFromEvent(envelope({
        type: 'assistant/message',
        payload: { text: 'a', durationMs: 900, firstTokenMs: bad },
      }));
      if (row === null || row.kind !== 'assistant') throw new Error('expected assistant row');
      expect(row.firstTokenMs).toBeUndefined();
    }
  });
});
// ---------------------------------------------------------------------------
// 流式 delta 行的渲染：streaming 的行是「还在长的正文」。
//
// 投影层在一次 flush 里整体替换 delta 行（rows.ts 的 setDeltas），所以屏幕上是
// 一段长出来的文本，而不是一批一批并列的新行——这正是「逐字增长」看得见的那一半。
// ---------------------------------------------------------------------------
describe('流式 delta 行的渲染', () => {
  function withDelta(text: string, reasoning = ''): RowAccumulator {
    const accumulator = new RowAccumulator();
    accumulator.push(envelope({ type: 'user/message', seq: 1, payload: { text: '写一句话' } }));
    accumulator.setDeltas([{ key: '1:1', turn: 1, step: 1, seq: 2, text, reasoning }]);
    return accumulator;
  }

  function onlyAssistant(accumulator: RowAccumulator) {
    const rows = accumulator.rows.filter((row) => row.kind === 'assistant');
    expect(rows).toHaveLength(1);
    const row = rows[0];
    if (row === undefined || row.kind !== 'assistant') throw new Error('the streaming row is missing');
    return row;
  }

  it('一行流式正文按 delta 的文本画，下一批替换它而不是再添一行', () => {
    const first = onlyAssistant(withDelta('逐字'));
    expect(first).toMatchObject({ key: 'delta:1:1', text: '逐字', streaming: true });

    const view = mount(<TranscriptRow row={first} />);
    expect(view.container.textContent).toContain('逐字');
    // 流式标记是给样式用的，也是这一行「还没被事件背书」的唯一外显。
    expect(view.container.querySelector('.row-streaming')).not.toBeNull();
    view.unmount();

    const grown = onlyAssistant(withDelta('逐字增长'));
    expect(grown.key).toBe('delta:1:1');
    const after = mount(<TranscriptRow row={grown} />);
    expect(after.container.textContent).toContain('逐字增长');
    after.unmount();
  });

  it('只有思考的流式 delta 也画成思考披露，而不是消失', () => {
    const row = onlyAssistant(withDelta('', '先查日志，再回答'));
    expect(row).toMatchObject({ text: '', reasoning: '先查日志，再回答', streaming: true });

    const view = mount(<TranscriptRow row={row} />);
    expect(view.container.querySelector('[data-variant="think"]')).not.toBeNull();
    expect(view.container.textContent).toContain('先查日志，再回答');
    view.unmount();
  });

  it('事件落地后同一条文本只出现一次，且不再是流式行', () => {
    const accumulator = withDelta('逐字增长');
    // 权威事件到了，delta 被摘掉（StreamMachine 的那条规则），这里喂的是摘掉之后的样子。
    accumulator.push(envelope({ type: 'assistant/message', seq: 2, payload: { text: '逐字增长' } }));
    accumulator.setDeltas([]);

    const row = onlyAssistant(accumulator);
    expect(row).toMatchObject({ text: '逐字增长', streaming: false });
    expect(accumulator.rows.filter((entry) => entry.kind === 'assistant')).toHaveLength(1);

    const view = mount(<TranscriptRow row={row} />);
    expect(view.container.querySelector('.row-streaming')).toBeNull();
    expect(view.container.textContent?.split('逐字增长').length).toBe(2);
    view.unmount();
  });
});

