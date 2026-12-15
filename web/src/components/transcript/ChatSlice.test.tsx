// DSH 聊天切片（vendor/chat）在 h 插槽下的行为判据。
// 组件源码逐字搬自 DSH（MIT），这里钉的是「接上 h 的 seats 之后」的事实：
// fence 工具条、思考折叠、未知块兜底、附件卡片、以及 TranscriptRow 集成不回退。
import { describe, expect, it } from 'vitest';
import { AssistantMarkdown } from '../../vendor/chat/chat/AssistantMarkdown';
import { ReasoningRow } from '../../vendor/chat/chat/ReasoningRow';
import { UserContent } from '../../vendor/chat/chat/UserContent';
import { TranscriptRow } from './TranscriptRow';
import { RunningStatus } from '../../vendor/chat/chat/RunningStatus';
import { loadImage, renderFactorySlot, renderSlot, setImageLoader, t, useDisclosure, useGroupAction, usePresentation } from './chatSeats';
import { rowFromEvent } from '../../state/transcript/rows';
import type { EventEnvelope } from '../../api/core/events';
import { interact, mount, waitFor } from '../../test/render';

const seats = {
  useDisclosure, usePresentation, useGroupAction, renderSlot, loadImage, t,
};

function envelope(type: string, payload: unknown): EventEnvelope {
  return { v: 1, seq: 1, id: 'evt-1', ts: 1_700_000_000_000, session: 'sess-1', type, payload };
}

describe('DSH 切片 — AssistantMarkdown', () => {
  it('fence 带语言标签与复制/换行工具条，复制真的写剪贴板', async () => {
    let written = '';
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text: string) => { written = text; } },
    });
    const view = mount(
      <AssistantMarkdown
        blocks={[{ kind: 'text', text: '看这段：\n```rs\nlet a = 1;\n```' }]}
        streaming={false}
        {...seats}
      />,
    );
    expect(view.container.textContent).toContain('rs');
    const buttons = [...view.container.querySelectorAll('button')];
    const copy = buttons.find((b) => b.textContent === '复制');
    const wrap = buttons.find((b) => b.textContent === '换行');
    expect(copy).toBeDefined();
    expect(wrap).toBeDefined();
    interact(() => copy?.click());
    await waitFor(() => view.container.textContent?.includes('已复制') === true);
    expect(written).toBe('let a = 1;');
    interact(() => wrap?.click());
    expect(view.container.querySelector('pre')?.className).toContain('md-pre-wrap');
    expect(view.container.textContent).toContain('不换行');
    view.unmount();
  });

  it('被中断的回合画「已停止」标记', () => {
    const view = mount(
      <AssistantMarkdown blocks={[{ kind: 'text', text: '半句话' }]} streaming={false} interrupted {...seats} />,
    );
    expect(view.container.textContent).toContain('已停止');
    expect(view.container.textContent).toContain('半句话');
    view.unmount();
  });

  it('未知块兜底成可展开的 JSON，不丢数据也不谎报类型', () => {
    const view = mount(
      <AssistantMarkdown blocks={[{ kind: 'other', block: { weird: 1 } }]} streaming={false} {...seats} />,
    );
    expect(view.container.textContent).toContain('未知块');
    const details = view.container.querySelector('details');
    expect(details).not.toBeNull();
    interact(() => { if (details) details.open = true; });
    expect(view.container.textContent).toContain('"weird": 1');
    view.unmount();
  });
});

describe('DSH 切片 — ReasoningRow', () => {
  it('收起时只预览首行（去掉 **），展开才画正文', () => {
    const view = mount(
      <ReasoningRow
        text={'**先查日志**\n第二行细节在这里'}
        running={false}
        useDisclosure={useDisclosure}
        usePresentation={usePresentation}
        renderSlot={renderSlot}
        t={t}
      />,
    );
    expect(view.container.textContent).toContain('思考过程');
    expect(view.container.textContent).toContain('先查日志');
    expect(view.container.textContent).not.toContain('第二行细节在这里');
    const head = view.container.querySelector('button');
    interact(() => head?.click());
    expect(view.container.textContent).toContain('第二行细节在这里');
    view.unmount();
  });

  it('流式中的思考带运行态与 shimmer 预览', () => {
    const view = mount(
      <ReasoningRow
        text={'正在想第一步'}
        running
        useDisclosure={useDisclosure}
        usePresentation={usePresentation}
        renderSlot={renderSlot}
        t={t}
      />,
    );
    expect(view.container.textContent).toContain('正在思考');
    expect(view.container.querySelector('[data-shimmer-decoration]')).not.toBeNull();
    view.unmount();
  });
});

describe('DSH 切片 — UserContent', () => {
  it('文件附件画卡片：名字、扩展名、大小；引用汇总成一行', () => {
    const view = mount(
      <UserContent
        content={{
          text: '看附件',
          attachments: [{ type: 'file', file: { name: 'report.pdf', bytes: 2048 } }],
          extraBlocks: [],
          referenceLabels: ['a.rs', 'b.rs'],
        }}
        loadImage={loadImage}
        facts={{}}
        renderSlot={renderSlot}
        renderFactorySlot={renderFactorySlot}
        t={t}
      />,
    );
    expect(view.container.textContent).toContain('report.pdf');
    expect(view.container.textContent).toContain('PDF');
    expect(view.container.textContent).toContain('2.0 KB');
    expect(view.container.textContent).toContain('引用：a.rs、b.rs');
    expect(view.container.querySelector('p.user-text')?.textContent).toBe('看附件');
    view.unmount();
  });
});

describe('DSH 切片二 — 消息动作 / 压缩标记 / 运行时钟', () => {
  it('用户行带复制按钮，点一下真写剪贴板并显示「已复制」', async () => {
    let written = '';
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text: string) => { written = text; } },
    });
    const row = rowFromEvent(envelope('user/message', { text: '把 README 改一行' }));
    if (row === null || row.kind !== 'user') throw new Error('expected user row');
    const view = mount(<TranscriptRow row={row} />);
    const copy = [...view.container.querySelectorAll('button')].find((b) => b.getAttribute('aria-label') === '复制');
    expect(copy).toBeDefined();
    interact(() => { copy?.click(); });
    await waitFor(() => written === '把 README 改一行');
    await waitFor(() => [...view.container.querySelectorAll('button')].some((b) => b.getAttribute('aria-label') === '已复制'));
    view.unmount();
  });

  it('用户行里的图片附件真的从 loader 取图，而不是只画一条附件名', async () => {
    setImageLoader(() => Promise.resolve('blob:haijiawe-shot'));
    const row = rowFromEvent(envelope('user/message', {
      text: '看这张',
      attachments: [{ kind: 'image', id: 'a'.repeat(32), name: ' shot.png', bytes: 2048, mediaType: 'image/png' }],
    }));
    if (row === null || row.kind !== 'user') throw new Error('expected user row');
    const view = mount(<TranscriptRow row={row} />);
    try {
      await waitFor(() => view.container.querySelector('.chat-user-image') !== null);
      const image = view.container.querySelector<HTMLImageElement>('.chat-user-image');
      expect(image?.getAttribute('src')).toBe('blob:haijiawe-shot');
      expect(image?.getAttribute('alt')).toBe(' shot.png');
    } finally {
      view.unmount();
      setImageLoader(null);
    }
  });

  it('助手行也有复制动作，且不额外画第二个时钟', () => {
    const row = rowFromEvent(envelope('assistant/message', { text: '改好了' }));
    if (row === null || row.kind !== 'assistant') throw new Error('expected assistant row');
    const view = mount(<TranscriptRow row={row} />);
    const labels = [...view.container.querySelectorAll('button')].map((b) => b.getAttribute('aria-label'));
    expect(labels).toContain('复制');
    // 时钟只由 row-meta 画一次：动作行传了 clock='end' 但没传 time。
    expect(view.container.querySelectorAll('[data-clock="end"]').length).toBe(1);
    view.unmount();
  });

  it('压缩标记可展开看模型实际读到的摘要', async () => {
    const row = rowFromEvent(envelope('context/compressed', {
      blockId: 'b'.repeat(32), from: 12, to: 40, messages: 29, summary: '早前的事被压成了一句话。',
    }));
    if (row === null || row.kind !== 'compressed') throw new Error('expected compressed row');
    const view = mount(<TranscriptRow row={row} />);
    expect(view.container.textContent).toContain('摘要已替换');
    const button = view.container.querySelector<HTMLButtonElement>('button[aria-expanded]');
    expect(button?.getAttribute('aria-expanded')).toBe('false');
    expect(view.container.textContent).not.toContain('早前的事被压成了一句话。');
    interact(() => { button?.click(); });
    await waitFor(() => view.container.textContent?.includes('早前的事被压成了一句话。') === true);
    expect(button?.getAttribute('aria-expanded')).toBe('true');
    view.unmount();
  });

  it('运行时钟显示已跑时长；holding 时不画也不播报', () => {
    const view = mount(<RunningStatus startTime={Date.now() - 65_000} paused={false} t={t} />);
    expect(view.container.textContent).toContain('正在思考');
    expect(view.container.textContent).toMatch(/1分/);
    expect(view.container.querySelector('[role="status"]')).not.toBeNull();
    view.unmount();

    const held = mount(<RunningStatus startTime={Date.now()} paused={false} holding t={t} />);
    expect(held.container.querySelector('[data-holding]')).not.toBeNull();
    expect(held.container.querySelector('[role="status"]')).toBeNull();
    held.unmount();
  });
});

describe('DSH 切片 — TranscriptRow 集成', () => {
  it('用户行仍画「你」与 user-text，助手行的 fence 带上工具条', () => {
    const user = rowFromEvent(envelope('user/message', { text: '把 README 改一行' }));
    if (user === null || user.kind !== 'user') throw new Error('expected user row');
    const uv = mount(<TranscriptRow row={user} />);
    expect(uv.container.textContent).toContain('你');
    expect(uv.container.querySelector('p.user-text')?.textContent).toBe('把 README 改一行');
    uv.unmount();

    const assistant = rowFromEvent(envelope('assistant/message', { text: '改好了：\n```toml\nx = 1\n```' }));
    if (assistant === null || assistant.kind !== 'assistant') throw new Error('expected assistant row');
    const av = mount(<TranscriptRow row={assistant} />);
    expect(av.container.textContent).toContain('助手');
    expect(av.container.textContent).toContain('toml');
    expect([...av.container.querySelectorAll('button')].some((b) => b.textContent === '复制')).toBe(true);
    av.unmount();
  });
});
