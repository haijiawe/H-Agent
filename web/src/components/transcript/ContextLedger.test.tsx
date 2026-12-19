import { describe, expect, it } from 'vitest';
import { ContextLedger } from './ContextLedger';
import { mount } from '../../test/render';
import type { Row } from '../../state/transcript/rows';

function context(extra: Record<string, unknown>): Row {
  return { kind: 'context', key: 'context:1', seq: 1, ts: 1, ...extra } as Row;
}

function answer(usage: unknown): Row {
  return {
    kind: 'assistant', key: 'assistant:2', seq: 2, ts: 2, text: 'ok', streaming: false, usage,
  } as Row;
}

describe('ContextLedger', () => {
  it('renders nothing without a request/context row', () => {
    const view = mount(<ContextLedger rows={[]} rowKeys={[]} />);
    expect(view.container.querySelector('[data-context-ledger]')).toBeNull();
    view.unmount();
  });

  it('shows the declared window and the occupancy percent', () => {
    const rows = [
      context({ model: 'm', contextWindow: 100_000 }),
      answer({ uncachedInputTokens: 80_000, cacheReadTokens: 10_000, cacheWriteTokens: 0, outputTokens: 5 }),
    ];
    const view = mount(<ContextLedger rows={rows} rowKeys={rows.map((row) => row.key)} />);
    expect(view.container.querySelector('.context-pill-value')?.textContent).toBe('90%');
    expect(view.container.querySelector('.context-pill')?.className).toContain('context-pill-bad');
    expect(view.container.textContent).toContain('90K');
    view.unmount();
  });

  it('does not invent a percent when no window was declared', () => {
    const rows = [context({ model: 'm' }), answer({ inputTokens: 1234, outputTokens: 7 })];
    const view = mount(<ContextLedger rows={rows} rowKeys={rows.map((row) => row.key)} />);
    expect(view.container.querySelector('.context-pill-value')?.textContent).toBe('1.2K');
    expect(view.container.querySelector('.context-meter')).toBeNull();
    expect(view.container.textContent).toContain('未声明窗口');
    view.unmount();
  });

  it('shows the tool-table bytes when the log recorded them', () => {
    const rows = [context({ tools: 7, toolsBytes: 2048, systemBytes: 4096 })];
    const view = mount(<ContextLedger rows={rows} rowKeys={rows.map((row) => row.key)} />);
    expect(view.container.textContent).toContain('工具表');
    expect(view.container.textContent).toContain('2.0 KB');
    expect(view.container.textContent).toContain('4.0 KB');
    view.unmount();
  });

  it('renders an em dash for unrecorded fields rather than zero', () => {
    const rows = [context({})];
    const view = mount(<ContextLedger rows={rows} rowKeys={rows.map((row) => row.key)} />);
    expect(view.container.textContent).toContain('—');
    expect(view.container.textContent).toContain('未记录');
    view.unmount();
  });
});
