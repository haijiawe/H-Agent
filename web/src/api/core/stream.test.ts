import { describe, expect, it } from 'vitest';
import type { Event, EventEnvelope } from './events';
import { StreamMachine } from './stream';
import type { DeltaFrame, EventsPage, EventFrame, SessionDetail, SnapshotFrame } from './types';

const PROTOCOL = 1;

function event(seq: number, type: string, payload?: unknown, extra: Partial<EventEnvelope> = {}): Event {
  return {
    v: 1,
    seq,
    id: `evt-${String(seq)}`,
    ts: 1_700_000_000_000 + seq,
    session: 'sess-1',
    type,
    ...(payload === undefined ? {} : { payload }),
    ...extra,
  };
}

function eventFrame(seq: number, type: string, payload?: unknown, extra: Partial<EventEnvelope> = {}): EventFrame {
  return { kind: 'event', protocol: PROTOCOL, event: event(seq, type, payload, extra) };
}

function snapshot(lastSeq: number): SnapshotFrame {
  const session: SessionDetail = {
    id: 'sess-1',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_000,
    status: 'running',
    lastSeq,
    turns: 1,
    workspace: 'D:/work',
    model: 'deepseek-chat',
  };
  return { kind: 'snapshot', protocol: PROTOCOL, lastSeq, session };
}

function delta(seq: number, turn: number, step: number, text: string, reasoning = ''): DeltaFrame {
  return { kind: 'delta', protocol: PROTOCOL, turn, step, seq, text, ...(reasoning === '' ? {} : { reasoning }) };
}

function page(from: number, to: number, lastSeq: number): EventsPage {
  const events: unknown[] = [];
  for (let seq = from; seq <= to; seq += 1) {
    events.push(event(seq, 'step/start', { step: seq }));
  }
  return { sessionId: 'sess-1', from, to, lastSeq, events, nextAfter: to };
}

function machine(): StreamMachine {
  const m = new StreamMachine('sess-1', PROTOCOL);
  m.apply({ kind: 'snapshot', frame: snapshot(0) });
  return m;
}

describe('StreamMachine ordering', () => {
  it('applies snapshot, then events, then deltas', () => {
    const m = machine();
    expect(m.state.session?.id).toBe('sess-1');

    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }) });
    m.apply({ kind: 'event', frame: eventFrame(2, 'user/message', { text: 'hi' }) });
    m.apply({ kind: 'event', frame: eventFrame(3, 'assistant/message', { text: 'Hel' }) });
    expect(m.state.events.map((e) => e.seq)).toEqual([1, 2, 3]);
    expect(m.state.lastSeq).toBe(3);
    expect(m.state.status).toBe('running');

    // The advisory delta for the step still rendering is buffered.
    m.apply({ kind: 'delta', frame: delta(4, 1, 2, 'lo th') });
    m.apply({ kind: 'delta', frame: delta(4, 1, 2, 'ere') });
    expect(m.state.deltas).toHaveLength(1);
    expect(m.state.deltas[0]?.text).toBe('lo there');
  });

  it('buffers reasoning and answer text on separate fields of one step', () => {
    const m = machine();
    m.apply({ kind: 'delta', frame: delta(1, 1, 1, '', '先想') });
    m.apply({ kind: 'delta', frame: delta(1, 1, 1, '', '一下') });
    expect(m.state.deltas).toHaveLength(1);
    expect(m.state.deltas[0]?.reasoning).toBe('先想一下');
    expect(m.state.deltas[0]?.text).toBe('');

    m.apply({ kind: 'delta', frame: delta(1, 1, 1, '答案') });
    expect(m.state.deltas[0]?.reasoning).toBe('先想一下');
    expect(m.state.deltas[0]?.text).toBe('答案');
  });

  it('drops buffered delta text once the authoritative event lands', () => {    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }) });
    m.apply({ kind: 'delta', frame: delta(2, 1, 1, 'partial wor') });
    expect(m.state.deltas).toHaveLength(1);

    m.apply({
      kind: 'event',
      frame: eventFrame(2, 'assistant/message', { text: 'partial words' }, { turn: 1, step: 1 }),
    });
    expect(m.state.deltas).toHaveLength(0);
    expect(m.state.events.at(-1)?.seq).toBe(2);
  });

  it('drops a delta whose seq was claimed by a non-assistant event', () => {
    const m = machine();
    // A tool call at seq 1 means no assistant/message text can still be
    // streamed under seq 1: deltas are advisory and must be backed by an
    // assistant/message event at the same seq.
    m.apply({ kind: 'delta', frame: delta(1, 1, 1, 'orphan text') });
    m.apply({ kind: 'event', frame: eventFrame(1, 'tool/call', { callId: 'call-1', tool: 'read' }) });
    expect(m.state.deltas).toHaveLength(0);
  });

  it('ignores a delta below the applied seq', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start') });
    m.apply({ kind: 'delta', frame: delta(1, 1, 1, 'late text') });
    expect(m.state.deltas).toHaveLength(0);
  });

  it('ignores a delta that arrives after its turn ended', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', undefined, { turn: 1 }) });
    m.apply({ kind: 'event', frame: eventFrame(2, 'assistant/message', { text: '收到' }, { turn: 1 }) });
    m.apply({ kind: 'event', frame: eventFrame(3, 'turn/end', { reason: 'stop' }, { turn: 1 }) });
    // The server stamps late deltas with "last seq + 1"; that number is past
    // every applied event, so seq alone cannot reject the frame.
    m.apply({ kind: 'delta', frame: delta(4, 1, 1, '收到') });
    expect(m.state.deltas).toHaveLength(0);
    expect(m.state.endedTurns).toEqual([1]);
  });

  it('accepts deltas again when a retry reuses the turn number', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', undefined, { turn: 1 }) });
    m.apply({ kind: 'event', frame: eventFrame(2, 'turn/end', { reason: 'error' }, { turn: 1 }) });
    m.apply({ kind: 'event', frame: eventFrame(3, 'turn/start', undefined, { turn: 1 }) });
    m.apply({ kind: 'delta', frame: delta(4, 1, 1, '重来一遍') });
    expect(m.state.endedTurns).toEqual([]);
    expect(m.state.deltas).toHaveLength(1);
    expect(m.state.deltas[0]?.text).toBe('重来一遍');
  });

  it('keeps unknown event types and never rejects them', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'future/thing', { whatever: true }) });
    expect(m.state.events).toHaveLength(1);
    expect(m.state.events[0]?.type).toBe('future/thing');
    expect(m.state.lastSeq).toBe(1);
  });
});

describe('StreamMachine reconnect', () => {
  it('never applies an event twice', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start') });
    m.apply({ kind: 'event', frame: eventFrame(2, 'user/message', { text: 'hi' }) });
    m.apply({ kind: 'event', frame: eventFrame(3, 'turn/end') });

    // Reconnect with ?after=3 replays 2 and 3: both are duplicates.
    m.apply({ kind: 'event', frame: eventFrame(2, 'user/message', { text: 'hi' }) });
    m.apply({ kind: 'event', frame: eventFrame(3, 'turn/end') });
    expect(m.state.events.map((e) => e.seq)).toEqual([1, 2, 3]);
    expect(m.state.lastSeq).toBe(3);
    expect(m.state.needsResync).toBe(false);
  });

  it('reports a resync when a seq gap appears instead of applying it', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start') });
    m.apply({ kind: 'event', frame: eventFrame(2, 'step/start') });

    const effects = m.apply({ kind: 'event', frame: eventFrame(5, 'step/end') });
    expect(effects).toEqual([{ kind: 'resync', after: 2, reason: 'gap' }]);
    expect(m.state.needsResync).toBe(true);
    // The gaping event is not applied, so the cursor still points at 2.
    expect(m.state.lastSeq).toBe(2);
    expect(m.state.events).toHaveLength(2);
  });

  it('refetches from lastSeq and catches up without duplicating', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start') });
    m.apply({ kind: 'event', frame: eventFrame(2, 'step/start') });
    m.apply({ kind: 'event', frame: eventFrame(5, 'step/end') });
    expect(m.state.needsResync).toBe(true);

    // GET /events?after=2&limit=100 returns 3..5 (2 is not replayed).
    m.apply({ kind: 'page', page: page(3, 5, 5) });
    expect(m.state.events.map((e) => e.seq)).toEqual([1, 2, 3, 4, 5]);
    expect(m.state.lastSeq).toBe(5);
    expect(m.state.needsResync).toBe(false);
    expect(m.state.streamError).toBeNull();
  });

  it('keeps resyncing when the page does not reach headSeq', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start') });
    m.apply({ kind: 'event', frame: eventFrame(4, 'step/start') });

    // Page is truncated: 2..3 read, but the server claims lastSeq 4.
    const effects = m.apply({ kind: 'page', page: page(2, 3, 4) });
    expect(m.state.lastSeq).toBe(3);
    expect(m.state.needsResync).toBe(true);
    expect(effects).toEqual([{ kind: 'resync', after: 3, reason: 'gap' }]);

    m.apply({ kind: 'page', page: page(4, 4, 4) });
    expect(m.state.lastSeq).toBe(4);
    expect(m.state.needsResync).toBe(false);
  });

  it('a page with a hole inside it keeps the stream untrustworthy', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start') });
    const holed: EventsPage = {
      sessionId: 'sess-1',
      from: 2,
      to: 4,
      lastSeq: 4,
      events: [event(2, 'step/start'), event(4, 'step/end')],
      nextAfter: 4,
    };
    m.apply({ kind: 'page', page: holed });
    expect(m.state.lastSeq).toBe(2);
    expect(m.state.needsResync).toBe(true);
    expect(m.state.streamError).toContain('jumps from seq 2 to 4');
  });

  it('treats a protocol mismatch as a resync, not a crash', () => {
    const m = machine();
    const effects = m.apply({ kind: 'event', frame: { ...eventFrame(1, 'turn/start'), protocol: 2 } });
    expect(effects[0]?.kind).toBe('resync');
    expect(m.state.needsResync).toBe(true);
    expect(m.state.streamError).toContain('protocol 2');
  });

  it('reports a fatal frame and stops trusting the stream', () => {
    const m = machine();
    const effects = m.apply({
      kind: 'stream-error',
      frame: { kind: 'error', protocol: PROTOCOL, fatal: true, error: { code: 'internal_error', message: 'boom' } },
    });
    expect(effects).toEqual([{ kind: 'fatal', message: 'boom' }]);
    expect(m.state.streamError).toBe('boom');
  });
});

describe('StreamMachine tail page catch-up', () => {
  function tailMachine(lastSeq: number): StreamMachine {
    const m = new StreamMachine('sess-1', PROTOCOL);
    const effects = m.apply({ kind: 'initial-page', page: page(1, 5, lastSeq) });
    if (lastSeq > 5) {
      expect(effects).toEqual([{ kind: 'resync', after: 5, reason: 'tail' }]);
    } else {
      expect(effects).toEqual([]);
    }
    return m;
  }

  it('accepts a delta after a lagging tail page catches up via the live snapshot and event', () => {
    const m = tailMachine(6);
    expect(m.state.needsResync).toBe(true);
    expect(m.state.lastSeq).toBe(5);
    expect(m.state.headSeq).toBe(6);

    m.apply({ kind: 'snapshot', frame: snapshot(6) });
    m.apply({ kind: 'event', frame: eventFrame(6, 'step/start', { step: 6 }) });
    m.apply({ kind: 'delta', frame: delta(7, 1, 1, '接着写') });

    expect(m.state.lastSeq).toBe(6);
    expect(m.state.headSeq).toBe(6);
    expect(m.state.needsResync).toBe(false);
    expect(m.state.deltas).toHaveLength(1);
    expect(m.state.deltas[0]?.text).toBe('接着写');
  });

  it('behaves the same as a tail page that was already at head', () => {
    const m = tailMachine(5);
    expect(m.state.needsResync).toBe(false);
    m.apply({ kind: 'snapshot', frame: snapshot(6) });
    m.apply({ kind: 'event', frame: eventFrame(6, 'step/start', { step: 6 }) });
    m.apply({ kind: 'delta', frame: delta(7, 1, 1, '接着写') });

    expect(m.state.lastSeq).toBe(6);
    expect(m.state.headSeq).toBe(6);
    expect(m.state.needsResync).toBe(false);
    expect(m.state.deltas).toHaveLength(1);
  });

  it('lets one forward page finish a lagging tail page', () => {
    const m = tailMachine(6);
    m.apply({ kind: 'page', page: page(6, 6, 6) });
    m.apply({ kind: 'delta', frame: delta(7, 1, 1, '补页后的增量') });
    expect(m.state.lastSeq).toBe(6);
    expect(m.state.needsResync).toBe(false);
    expect(m.state.deltas).toHaveLength(1);
  });

  it('does not clear a real seq gap just because the cursor reached the head', () => {
    const m = machine();
    m.apply({ kind: 'snapshot', frame: snapshot(4) });
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }, { turn: 1 }) });
    const effects = m.apply({ kind: 'event', frame: eventFrame(4, 'step/end') });
    expect(effects).toEqual([{ kind: 'resync', after: 1, reason: 'gap' }]);
    expect(m.state.needsResync).toBe(true);

    // Events 2 and 3 arrive later; the cursor reaches head, but the hole was
    // a protocol fault and only a GET /events page may clear it.
    m.apply({ kind: 'event', frame: eventFrame(2, 'step/start') });
    m.apply({ kind: 'event', frame: eventFrame(3, 'step/end') });
    expect(m.state.lastSeq).toBe(3);
    m.apply({ kind: 'event', frame: eventFrame(4, 'step/end') });
    expect(m.state.lastSeq).toBe(4);
    expect(m.state.needsResync).toBe(true);
    m.apply({ kind: 'delta', frame: delta(5, 1, 1, '缺口期间不能相信') });
    expect(m.state.deltas).toEqual([]);

    m.apply({ kind: 'page', page: page(4, 4, 4) });
    expect(m.state.needsResync).toBe(false);
    m.apply({ kind: 'delta', frame: delta(5, 1, 1, '重同步后可相信') });
    expect(m.state.deltas).toHaveLength(1);
  });

  it('does not clear a protocol mismatch on cursor catch-up', () => {
    const m = tailMachine(5);
    const effects = m.apply({
      kind: 'event',
      frame: { ...eventFrame(6, 'step/start', { step: 6 }), protocol: 2 },
    });
    expect(effects).toEqual([{ kind: 'resync', after: 5, reason: 'protocol' }]);
    m.apply({ kind: 'event', frame: eventFrame(6, 'step/start', { step: 6 }) });
    expect(m.state.lastSeq).toBe(6);
    expect(m.state.needsResync).toBe(true);
    m.apply({ kind: 'delta', frame: delta(7, 1, 1, '协议错误期间丢弃') });
    expect(m.state.deltas).toEqual([]);
  });

  it('ignores duplicate events while a lagging tail page catches up', () => {
    const m = tailMachine(6);
    m.apply({ kind: 'snapshot', frame: snapshot(6) });
    m.apply({ kind: 'event', frame: eventFrame(5, 'step/start', { step: 5 }) });
    expect(m.state.needsResync).toBe(true);
    expect(m.state.events).toHaveLength(5);
    m.apply({ kind: 'event', frame: eventFrame(6, 'step/start', { step: 6 }) });
    expect(m.state.needsResync).toBe(false);
    expect(m.state.events.map((e) => e.seq)).toEqual([1, 2, 3, 4, 5, 6]);
    m.apply({ kind: 'delta', frame: delta(7, 1, 1, '重复事件不影响增量') });
    expect(m.state.deltas).toHaveLength(1);
  });

  it('clears a stale tail-page head when the live snapshot is not ahead', () => {
    const m = tailMachine(6);
    m.apply({ kind: 'snapshot', frame: snapshot(5) });
    expect(m.state.lastSeq).toBe(5);
    expect(m.state.headSeq).toBe(5);
    expect(m.state.needsResync).toBe(false);
    m.apply({ kind: 'delta', frame: delta(6, 1, 1, '服务端头部就是 5') });
    expect(m.state.deltas).toHaveLength(1);
  });
});

describe('StreamMachine approvals and status', () => {
  it('surfaces an approval request and clears it on the decision', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start') });
    m.apply({
      kind: 'event',
      frame: eventFrame(2, 'approval/request', {
        approvalId: 'ap-1',
        callId: 'call-1',
        tool: 'exec',
        args: { argv: ['git', 'status'] },
      }),
    });
    expect(m.state.status).toBe('awaiting_approval');
    expect(m.state.session?.pendingApproval?.approvalId).toBe('ap-1');
    expect(m.state.session?.pendingApproval?.tool).toBe('exec');

    m.apply({ kind: 'event', frame: eventFrame(3, 'approval/decision', { approvalId: 'ap-1', decision: 'allow' }) });
    expect(m.state.session?.pendingApproval).toBeUndefined();
    expect(m.state.status).toBe('running');
  });

  it('keeps a timed question from blocking a running turn', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }, { turn: 1 }) });
    m.apply({
      kind: 'event',
      frame: eventFrame(2, 'approval/request', {
        approvalId: 'q-1',
        callId: 'call-q',
        tool: 'ask_user',
        kind: 'question',
        timed: true,
        waitMs: 30_000,
      }),
    });
    expect(m.state.status).toBe('running');
    expect(m.state.session?.pendingApproval).toBeUndefined();
    expect(m.state.session?.pendingQuestions?.map((item) => item.approvalId)).toEqual(['q-1']);
  });

  it('does not start a turn when a timed question is answered after turn/end', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }, { turn: 1 }) });
    m.apply({
      kind: 'event',
      frame: eventFrame(2, 'approval/request', {
        approvalId: 'q-1',
        callId: 'call-q',
        tool: 'ask_user',
        kind: 'question',
        timed: true,
      }),
    });
    m.apply({ kind: 'event', frame: eventFrame(3, 'turn/end', { reason: 'stop' }, { turn: 1 }) });
    expect(m.state.status).toBe('idle');

    m.apply({
      kind: 'event',
      frame: eventFrame(4, 'approval/decision', { approvalId: 'q-1', decision: 'allow', note: 'yes' }),
    });
    expect(m.state.status).toBe('idle');
    expect(m.state.session?.pendingQuestions ?? []).toEqual([]);
  });

  it('keeps a blocking approval and a timed question independent', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }, { turn: 1 }) });
    m.apply({
      kind: 'event',
      frame: eventFrame(2, 'approval/request', { approvalId: 'ap-1', callId: 'call-1', tool: 'exec' }),
    });
    m.apply({
      kind: 'event',
      frame: eventFrame(3, 'approval/request', {
        approvalId: 'q-1',
        callId: 'call-q',
        tool: 'ask_user',
        kind: 'question',
        timed: true,
      }),
    });
    expect(m.state.status).toBe('awaiting_approval');
    expect(m.state.session?.pendingApproval?.approvalId).toBe('ap-1');
    expect(m.state.session?.pendingQuestions?.map((item) => item.approvalId)).toEqual(['q-1']);

    m.apply({ kind: 'event', frame: eventFrame(4, 'approval/decision', { approvalId: 'q-1', decision: 'allow' }) });
    expect(m.state.status).toBe('awaiting_approval');
    expect(m.state.session?.pendingApproval?.approvalId).toBe('ap-1');
    expect(m.state.session?.pendingQuestions ?? []).toEqual([]);

    m.apply({ kind: 'event', frame: eventFrame(5, 'approval/decision', { approvalId: 'ap-1', decision: 'allow' }) });
    expect(m.state.status).toBe('running');
    expect(m.state.session?.pendingApproval).toBeUndefined();
  });

  it('does not let an old decision clear a newer blocking approval', () => {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }, { turn: 1 }) });
    m.apply({
      kind: 'event',
      frame: eventFrame(2, 'approval/request', { approvalId: 'ap-1', callId: 'call-1', tool: 'exec' }),
    });
    m.apply({
      kind: 'event',
      frame: eventFrame(3, 'approval/request', { approvalId: 'ap-2', callId: 'call-2', tool: 'write' }),
    });
    expect(m.state.session?.pendingApproval?.approvalId).toBe('ap-2');

    m.apply({ kind: 'event', frame: eventFrame(4, 'approval/decision', { approvalId: 'ap-1', decision: 'deny' }) });
    expect(m.state.status).toBe('awaiting_approval');
    expect(m.state.session?.pendingApproval?.approvalId).toBe('ap-2');

    m.apply({ kind: 'event', frame: eventFrame(5, 'approval/decision', { approvalId: 'ap-2', decision: 'allow' }) });
    expect(m.state.status).toBe('running');
    expect(m.state.session?.pendingApproval).toBeUndefined();
  });

  it('folds a cold tail page with the same timed-question and approval rules', () => {
    const m = new StreamMachine('sess-1', PROTOCOL);
    const timedPage: EventsPage = {
      sessionId: 'sess-1',
      from: 1,
      to: 3,
      lastSeq: 3,
      events: [
        event(1, 'turn/start', { turn: 1 }, { turn: 1 }),
        event(2, 'approval/request', {
          approvalId: 'q-1',
          callId: 'call-q',
          tool: 'ask_user',
          kind: 'question',
          timed: true,
        }),
        event(3, 'turn/end', { reason: 'stop' }, { turn: 1 }),
      ],
      nextAfter: 3,
    };
    m.apply({ kind: 'initial-page', page: timedPage });
    expect(m.state.status).toBe('idle');

    const m2 = new StreamMachine('sess-1', PROTOCOL);
    const blockedPage: EventsPage = {
      sessionId: 'sess-1',
      from: 1,
      to: 2,
      lastSeq: 2,
      events: [
        event(1, 'turn/start', { turn: 1 }, { turn: 1 }),
        event(2, 'approval/request', { approvalId: 'ap-1', callId: 'call-1', tool: 'exec' }),
      ],
      nextAfter: 2,
    };
    m2.apply({ kind: 'initial-page', page: blockedPage });
    expect(m2.state.status).toBe('awaiting_approval');
  });
});

describe('StreamMachine snapshot merge', () => {
  it('keeps HTTP-only members when a frozen snapshot arrives', () => {
    const m = machine();
    // The HTTP detail carries members the frozen snapshot does not.
    m.state.session = { ...m.state.session!, title: '把 README 改一行', workbench: 'code' };
    const frame = snapshot(4);
    frame.session = { ...frame.session, status: 'idle' };
    m.apply({ kind: 'snapshot', frame });
    expect(m.state.session?.title).toBe('把 README 改一行');
    expect(m.state.session?.workbench).toBe('code');
    // The snapshot is authoritative for what it does carry.
    expect(m.state.session?.status).toBe('idle');
    expect(m.state.status).toBe('idle');
    expect(m.state.session?.lastSeq).toBe(4);
  });
});
// ---------------------------------------------------------------------------
// 流式逐字增长的前提：delta 与它对应的权威事件分两批到达时，机器交给界面的
// 是「先一段可增长的流式文本，事件落地后换成权威文本，且不留下第二条」。
//
// 浏览器里看不到中间值不是这条链路坏了，而是两批被并成了一批：服务端按
// delta_interval（crates/server/src/server.rs 的默认 50ms）发帧，866ms 的
// stub 答完时 6 帧全落进同一个 16ms flush。这里把两批直接分开，钉住规则本身。
// ---------------------------------------------------------------------------
describe('StreamMachine 流式逐字增长', () => {
  /** 事件只到 seq 2（turn/start、step/start），delta 说的是 seq 3。 */
  function atStepOne(): StreamMachine {
    const m = machine();
    m.apply({ kind: 'event', frame: eventFrame(1, 'turn/start', { turn: 1 }) });
    m.apply({ kind: 'event', frame: eventFrame(2, 'step/start', { turn: 1, step: 1 }) });
    return m;
  }

  it('delta 先到：它被缓冲成一条待事件背书的文本，游标不动', () => {
    const m = atStepOne();
    m.apply({ kind: 'delta', frame: delta(3, 1, 1, '逐字') });
    m.apply({ kind: 'delta', frame: delta(3, 1, 1, '增长') });

    expect(m.state.deltas).toHaveLength(1);
    expect(m.state.deltas[0]).toMatchObject({ key: '1:1', turn: 1, step: 1, seq: 3, text: '逐字增长' });
    // 事件还没落盘：游标停在被最后一条事件占据的 seq 上。
    expect(m.state.lastSeq).toBe(2);
  });

  it('事件后到：权威文本赢，那条 delta 被摘掉，不会留下第二条正文', () => {
    const m = atStepOne();
    m.apply({ kind: 'delta', frame: delta(3, 1, 1, '逐字') });
    expect(m.state.deltas).toHaveLength(1);

    m.apply({
      kind: 'event',
      frame: eventFrame(3, 'assistant/message', { text: '逐字增长' }, { turn: 1, step: 1 }),
    });

    expect(m.state.deltas).toEqual([]);
    expect(m.state.lastSeq).toBe(3);
    const last = m.state.events.at(-1);
    expect(last).toMatchObject({ type: 'assistant/message', seq: 3 });
    expect((last?.payload as { text?: string } | undefined)?.text).toBe('逐字增长');
  });

  it('事件落地之后再到一个更小的 seq：被丢弃，一个字都不进缓冲', () => {
    const m = atStepOne();
    m.apply({
      kind: 'event',
      frame: eventFrame(3, 'assistant/message', { text: '答完了' }, { turn: 1, step: 1 }),
    });

    // 服务端 flush 那一刻的 seq 已经成了权威事件：迟到的 delta 没有可背书的位置。
    m.apply({ kind: 'delta', frame: delta(3, 1, 1, '迟到的文本') });
    m.apply({ kind: 'delta', frame: delta(2, 1, 1, '更迟到的文本') });

    expect(m.state.deltas).toEqual([]);
    expect(m.state.lastSeq).toBe(3);
    expect(m.state.events).toHaveLength(3);
  });

  it('分几批到达的 delta 都落在同一个缓冲里，文本是一条一条接上去的', () => {
    const m = atStepOne();
    const texts: string[] = [];
    for (const chunk of ['逐字', '增长', '了两句']) {
      m.apply({ kind: 'delta', frame: delta(3, 1, 1, chunk) });
      texts.push(m.state.deltas[0]?.text ?? '');
      expect(m.state.deltas).toHaveLength(1);
    }
    expect(texts).toEqual(['逐字', '逐字增长', '逐字增长了两句']);
  });

  it('seq 抬高的同一 key 是新的一步，换上新的文本而不是接在旧文本后面', () => {
    const m = atStepOne();
    m.apply({ kind: 'delta', frame: delta(3, 1, 1, '第一步的文本') });
    // 新一步复用了 (turn, step) 这个 key：旧文本没有事件能背书它。
    m.apply({ kind: 'delta', frame: delta(5, 1, 1, '第二步的文本') });
    expect(m.state.deltas).toHaveLength(1);
    expect(m.state.deltas[0]).toMatchObject({ seq: 5, text: '第二步的文本' });
  });
});
