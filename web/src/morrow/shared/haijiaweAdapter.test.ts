// haijiaweAdapter 的纯函数测试：输入是投影行，输出是 Morrow 模型，不需要 DOM。
import { describe, expect, it } from 'vitest';
import { setLocale } from '../../i18n';
import {
  adapt,
  adapterStatus,
  canvasDocFromFile,
  loadCanvasDocument,
  pickCanvasDocument,
  relativeTime,
  rowsToMessages,
  sessionGroup,
  workspaceLabel,
  type AdapterInput,
} from './haijiaweAdapter';
import type { Row } from '../../state/transcript/rows';
import type { DirListing, FileEntry, FileText } from '../../api/workspace/workbench';

function dir(entries: Array<[string, 'file' | 'dir']>): DirListing {
  return {
    path: '',
    entries: entries.map(([name, kind]): FileEntry => ({ name, kind })),
  };
}

function file(partial: Partial<FileText>): FileText {
  return { path: 'README.md', size: 1, text: 'body', truncated: false, binary: false, sha256: '', ...partial };
}

function row(partial: Record<string, unknown>): Row {
  return { key: String(partial['key']), seq: Number(partial['seq']), ts: 0, ...partial } as unknown as Row;
}

const base: AdapterInput = {
  sessionId: 'sess-1',
  status: 'idle',
  connecting: false,
  needsResync: false,
  rows: [],
  title: '',
  workspace: 'C:\\work\\repo',
  model: '',
  version: '0.4.0',
  sessions: [],
  canvasOpen: true,
  permissionPresets: [
    { value: 'read-only', name: 'read-only', sandbox: 'read-only', approve: 'web' },
    { value: 'workspace-write', name: 'workspace-write', sandbox: 'workspace-write', approve: 'web' },
    { value: 'danger-full-access', name: 'danger-full-access', sandbox: 'full-access', approve: 'never' },
  ],
  defaultSandbox: 'workspace-write',
  defaultApprove: 'web',
};

describe('haijiaweAdapter', () => {
  it('maps the four status words the header already uses', () => {
    expect(adapterStatus({ status: 'idle', connecting: true, needsResync: false })).toBe('connecting');
    expect(adapterStatus({ status: 'idle', connecting: false, needsResync: true })).toBe('resync');
    expect(adapterStatus({ status: 'ended', connecting: false, needsResync: false })).toBe('ended');
    expect(adapterStatus({ status: 'running', connecting: false, needsResync: false })).toBe('live');
  });

  it('localizes the unnamed session title instead of hard-coding Chinese', async () => {
    await setLocale('en');
    try {
      expect(adapt(base).title).toBe('Untitled session');
    } finally {
      await setLocale('zh');
    }
  });

  it('keeps user and assistant rows, and folds a run of tool rows into one group', () => {
    const rows: Row[] = [
      row({ kind: 'user', key: 'u1', seq: 1, text: 'hello', attachments: 0, attachmentLabels: [] }),
      row({ kind: 'tool', key: 't1', seq: 2, callId: 'c1', tool: 'read', args: { path: 'a.ts' }, output: 'const a = 1', truncated: false, done: true, ok: true, durationMs: 42 }),
      row({ kind: 'tool', key: 't2', seq: 3, callId: 'c2', tool: 'grep', args: { q: 'a' }, truncated: false, done: false }),
      row({ kind: 'assistant', key: 'a1', seq: 4, text: 'hi', streaming: true }),
    ];
    const messages = rowsToMessages(rows);
    expect(messages.map((message) => message.kind)).toEqual(['user', 'exec', 'assistant']);
    const exec = messages[1];
    if (exec === undefined || exec.kind !== 'exec') throw new Error('expected an exec group');
    expect(exec.items.map((item) => item.status)).toEqual(['done', 'running']);
    expect(exec.items[0]).toMatchObject({
      label: 'read',
      args: { path: 'a.ts' },
      output: 'const a = 1',
      durationMs: 42,
    });
    expect(exec.status).toBe('running');
    const assistant = messages[2];
    if (assistant === undefined || assistant.kind !== 'assistant') throw new Error('expected assistant');
    expect(assistant.streaming).toBe(true);
  });

  it('shows reasoning as its own thinking row, never merged into the answer', () => {
    const rows: Row[] = [
      row({ kind: 'assistant', key: 'a1', seq: 1, text: 'answer', streaming: false, reasoning: 'thought' }),
    ];
    const messages = rowsToMessages(rows);
    expect(messages.map((message) => message.kind)).toEqual(['thinking', 'assistant']);
  });

  it('keeps the attachments and seq a user row recorded', () => {
    const rows: Row[] = [
      row({
        kind: 'user',
        key: 'u1',
        seq: 7,
        text: '看这张图',
        attachments: 1,
        attachmentLabels: ['shot.png'],
        attachmentItems: [
          { id: 'blob1', kind: 'image', name: 'shot.png', bytes: 32, mediaType: 'image/png' },
          { kind: 'file', path: 'README.md', name: 'README.md', bytes: 10 },
        ],
      }),
    ];
    const messages = rowsToMessages(rows);
    const user = messages[0];
    if (user === undefined || user.kind !== 'user') throw new Error('expected user');
    expect(user.seq).toBe(7);
    expect(user.attachments).toEqual([
      { id: 'blob1', kind: 'image', name: 'shot.png', bytes: 32, mediaType: 'image/png' },
      { kind: 'file', path: 'README.md', name: 'README.md', bytes: 10 },
    ]);
  });

  it('reads the plan out of todo_write instead of counting messages', () => {
    const rows: Row[] = [
      row({
        kind: 'tool',
        key: 'p1',
        seq: 1,
        callId: 'c1',
        tool: 'todo_write',
        args: {
          items: [
            { text: 'a', status: 'completed' },
            { text: 'b', status: 'completed' },
            { text: 'c', status: 'pending' },
          ],
        },
        truncated: false,
        done: true,
        ok: true,
      }),
    ];
    const model = adapt({ ...base, rows });
    expect(model.plan).toEqual({ done: 2, total: 3 });
  });

  it('leaves the composer running only while a turn is open', () => {
    expect(adapt({ ...base, status: 'running' }).composer.running).toBe(true);
    expect(adapt({ ...base, status: 'awaiting_approval' }).composer.disabled).toBe(true);
    expect(adapt({ ...base, status: 'idle' }).composer.running).toBe(false);
  });

  it('draws a turn separator only at the start of a turn, carrying its end seq', () => {
    const rows: Row[] = [
      row({ kind: 'turn', key: 't1', seq: 1, turn: 1, phase: 'start' }),
      row({ kind: 'user', key: 'u1', seq: 2, text: '你好' }),
      row({ kind: 'assistant', key: 'a1', seq: 3, text: '答案', streaming: false }),
      row({ kind: 'turn', key: 't2', seq: 4, turn: 1, phase: 'end', reason: 'ok' }),
    ];
    const messages = rowsToMessages(rows);
    const kinds = messages.map((m) => m.kind);
    expect(kinds.filter((k) => k === 'turn').length).toBe(1);
    const turn = messages.find((m) => m.kind === 'turn');
    expect(turn?.kind === 'turn' ? turn.endSeq : undefined).toBe(4);
    const assistant = messages.find((m) => m.kind === 'assistant');
    expect(assistant?.kind === 'assistant' ? assistant.seq : undefined).toBe(3);
  });

  it('keeps an error row instead of dropping it', () => {
    const rows: Row[] = [
      row({ kind: 'error', key: 'e1', seq: 1, message: 'llm openai: transport: 10060', retryable: false }),
    ];
    const first = rowsToMessages(rows)[0];
    expect(first?.kind).toBe('error');
    expect(first?.kind === 'error' ? first.message : '').toContain('10060');
  });

  it('says 未记录 for a model the log never recorded', () => {
    expect(adapt(base).composer.model).toBe('未记录');
  });

  it('names the permission preset the log recorded instead of hard-coding one', () => {
    expect(adapt({ ...base, sandbox: 'workspace-write', approve: 'web' }).composer.permission).toBe('工作区内修改');
    expect(adapt({ ...base, sandbox: 'read-only', approve: 'web' }).composer.permission).toBe('仅可查看');
    expect(adapt({ ...base, sandbox: 'full-access', approve: 'never' }).composer.permission).toBe('完全权限');
    // 日志没记时才退到进程默认——那是建会话时真正落下的组合。
    expect(adapt(base).composer.permission).toBe('工作区内修改');
    expect(adapt({ ...base, sandbox: 'full-access', approve: 'never' }).composer.permission).toBe('完全权限');
    // 不是任何预设的组合就是自定义，不硬套到最近的一档。
    expect(adapt({ ...base, sandbox: 'workspace-write', approve: 'never' }).composer.permission).toBe('自定义');
    expect(adapt({ ...base, sandbox: 'workspace-write', approve: 'never' }).composer.permissionValue).toBe('custom');
    // 进程没给预设表：不写死「每次询问」冒充事实。
    expect(adapt({ ...base, permissionPresets: [] }).composer.permission).toBe('未记录');
  });

  it('lists the sessions it was given instead of claiming there are none', () => {
    const model = adapt({
      ...base,
      sessions: [
        { id: 'a', title: '第一个会话', group: 'haijiawe-master' },
        { id: 'b', title: '', group: 'e2e-workspace' },
      ],
    });
    expect(model.sessions.map((session) => session.id)).toEqual(['a', 'b']);
    // 没有标题的会话不许画空白，也不许编标签：标题位放占位词并打上 untitled，
    // 让重命名从空串开始、时刻走 meta 列。
    expect(model.sessions[1]?.title).toBe('未命名');
    expect(model.sessions[1]?.untitled).toBe(true);
    expect(model.sessions[0]?.untitled).toBeUndefined();
  });

  it('groups the sidebar by day, the way Morrow does, not by workspace', () => {
    const now = new Date(2026, 10, 26, 16, 0, 0).getTime();
    const today = new Date(2026, 10, 26, 9, 0, 0).getTime();
    const yesterday = new Date(2026, 10, 25, 9, 0, 0).getTime();
    const lastWeek = new Date(2026, 10, 18, 9, 0, 0).getTime();
    expect(sessionGroup(today, now)).toBe('今天');
    expect(sessionGroup(yesterday, now)).toBe('昨天');
    expect(sessionGroup(lastWeek, now)).toBe('更早');
    // 没有 updatedAt 的会话不许猜成「今天」。
    expect(sessionGroup(undefined, now)).toBe('更早');
  });

  it('writes a relative time the way the sidebar shows it', () => {
    const now = Date.now();
    expect(relativeTime(now - 5_000)).toBe('刚刚');
    expect(relativeTime(now - 5 * 60_000)).toBe('5 分钟前');
    expect(relativeTime(now - 3 * 3_600_000)).toBe('3 小时前');
  });

  it('picks the one document worth showing, and nothing when there is none', () => {
    // 空目录与全是目录：不编一份假文档。
    expect(pickCanvasDocument(dir([]))).toBeNull();
    expect(pickCanvasDocument(dir([['src', 'dir'], ['docs', 'dir']]))).toBeNull();

    // 后缀分档：.md 压过 .ts，.ts 压过其他文本。
    expect(pickCanvasDocument(dir([['zeta.ts', 'file'], ['alpha.md', 'file'], ['notes.txt', 'file']]))?.name)
      .toBe('alpha.md');
    expect(pickCanvasDocument(dir([['alpha.txt', 'file'], ['zeta.tsx', 'file']]))?.name).toBe('zeta.tsx');
    // 机器文件不是文档：一份 .json 画在「文档」面板里既不解释这个仓库，
    // 又会把真正的说明挤掉。只剩它时宁可走空态。
    expect(pickCanvasDocument(dir([['b.txt', 'file'], ['a.json', 'file']]))?.name).toBe('b.txt');
    expect(pickCanvasDocument(dir([['a.json', 'file'], ['b.lock', 'file']]))).toBeNull();
  });

  it('skips hidden build artefacts instead of drawing them as documents', () => {
    // 真机上踩到的：画布把工作区根的 .rustc_info.json 当文档渲染了出来。
    const root = dir([
      ['.rustc_info.json', 'file'],
      ['.gitignore', 'file'],
      ['README.md', 'file'],
    ]);
    expect(pickCanvasDocument(root)?.name).toBe('README.md');
    // 只有隐藏文件时，空态比画一个机器文件诚实。
    expect(pickCanvasDocument(dir([['.rustc_info.json', 'file']]))).toBeNull();
  });

  it('puts README and AGENTS.md ahead of ordinary markdown, README first', () => {
    // 这条钉的是一个真实观感问题：只按名字码位序，根目录永远挑到 AGENTS.md
    // （A 在 R 前），而点开右栏的人通常想看 README。
    const root = dir([
      ['AGENTS.md', 'file'],
      ['README.md', 'file'],
      ['CHANGELOG.md', 'file'],
    ]);
    expect(pickCanvasDocument(root)?.name).toBe('README.md');
    // 没有 README 时 AGENTS.md 仍然优先于普通 markdown。
    expect(pickCanvasDocument(dir([['AGENTS.md', 'file'], ['CHANGELOG.md', 'file']]))?.name).toBe('AGENTS.md');
    // README 与 index 是两档，不是同档按名字：否则 index 会因为 i < r 压过 README。
    expect(pickCanvasDocument(dir([['index.md', 'file'], ['readme.md', 'file']]))?.name).toBe('readme.md');
    expect(pickCanvasDocument(dir([['index.md', 'file'], ['AGENTS.md', 'file']]))?.name).toBe('index.md');
  });

  it('breaks ties inside one tier by name, not by the order the server listed', () => {
    expect(pickCanvasDocument(dir([['b.md', 'file'], ['a.md', 'file'], ['C.md', 'file']]))?.name).toBe('C.md');
    // 目录即便名字更小也不参与挑选。
    expect(pickCanvasDocument(dir([['a-dir', 'dir'], ['z.md', 'file']]))?.name).toBe('z.md');
  });

  it('reads the chosen file for real, and keeps the empty state when the read fails', async () => {
    const calls: string[] = [];
    const files = {
      listDir: async (): Promise<DirListing> => {
        calls.push('listDir:');
        return dir([['src', 'dir'], ['README.md', 'file'], ['main.ts', 'file']]);
      },
      readFile: async (_sid: string, path: string): Promise<FileText> => {
        calls.push('readFile:' + path);
        return file({ path, text: '# hello' });
      },
    };
    expect(await loadCanvasDocument('sess-1', files)).toEqual({
      kind: 'markdown',
      title: 'README.md',
      text: '# hello',
    });
    expect(calls).toEqual(['listDir:', 'readFile:README.md']);

    // 列举失败 / 读取失败 / 空目录：都回到 null，不抛错。
    const boom = {
      listDir: async (): Promise<DirListing> => {
        throw new Error('no session');
      },
      readFile: async (): Promise<FileText> => file({}),
    };
    expect(await loadCanvasDocument('sess-1', boom)).toBeNull();
    const unreadable = {
      listDir: async (): Promise<DirListing> => dir([['a.md', 'file']]),
      readFile: async (): Promise<FileText> => {
        throw new Error('gone');
      },
    };
    expect(await loadCanvasDocument('sess-1', unreadable)).toBeNull();
    const empty = {
      listDir: async (): Promise<DirListing> => dir([]),
      readFile: async (): Promise<FileText> => file({}),
    };
    expect(await loadCanvasDocument('sess-1', empty)).toBeNull();
  });

  it('says out loud when a file is binary or truncated, instead of drawing nothing', () => {
    expect(canvasDocFromFile(file({ path: 'docs/x.md', text: 'hi' })).kind).toBe('markdown');
    expect(canvasDocFromFile(file({ path: 'src/x.ts', text: 'hi' })).kind).toBe('text');

    const binary = canvasDocFromFile(file({ path: 'logo.png', text: '', binary: true }));
    expect(binary.text).toBe('这是二进制文件，预览不显示');

    const truncated = canvasDocFromFile(file({ path: 'big.md', text: 'x', truncated: true }));
    expect(truncated.title).toContain('已截断');

    // 空字符串不许当正常正文画出来。
    expect(canvasDocFromFile(file({ path: 'empty.md', text: '' })).text.trim()).not.toBe('');
  });

  it('puts the read document into the canvas, and leaves the empty state otherwise', () => {
    expect(adapt(base).canvas?.document).toEqual({ kind: 'html', title: '画布' });
    const doc = canvasDocFromFile(file({ path: 'notes.md', text: 'body' }));
    expect(adapt({ ...base, canvasDocument: doc }).canvas?.document).toEqual({
      kind: 'markdown',
      title: 'notes.md',
      text: 'body',
    });
  });

  it('labels a workspace group with its last directory, not the whole path', () => {
    // 服务端在 Windows 上给的是 \\?\ 前缀的扩展长度路径。
    expect(workspaceLabel('\\\\?\\E:\\GitHub\\我的项目\\haijiawe-master')).toBe('haijiawe-master');
    expect(workspaceLabel('E:\\haijiawe-target\\e2e-workspace')).toBe('e2e-workspace');
    expect(workspaceLabel('/home/me/project/')).toBe('project');
    expect(workspaceLabel('')).toBe('临时');
    expect(workspaceLabel('   ')).toBe('临时');
  });
});
