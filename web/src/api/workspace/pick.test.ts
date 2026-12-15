// The folder picker's wire shape and its polling loop.
//
// The loop is tested with a stand-in transport and a no-op pause: what matters
// is that `waiting` never ends the promise, `done` carries the path, `cancelled`
// resolves to null (not an error), and `failed` rejects with the server's own
// sentence — the four branches the page turns into four different screens.
import { describe, expect, it } from 'vitest';
import {
  parsePickStart,
  parsePickStatus,
  pickWorkspaceFolder,
  type PickTransport,
  type WorkspacePickStatus,
} from './pick';

function status(partial: Partial<WorkspacePickStatus>): WorkspacePickStatus {
  return { id: 'p1', state: 'waiting', path: '', message: '', ...partial };
}

function transport(answers: WorkspacePickStatus[]): PickTransport & { starts: string[] } {
  const starts: string[] = [];
  const queue = [...answers];
  if (queue.length === 0) queue.push(status({}));
  let index = 0;
  return {
    starts,
    beginWorkspacePick: (start) => {
      starts.push(start);
      return Promise.resolve({ id: 'p1', state: 'waiting' });
    },
    workspacePickStatus: () => {
      const answer = queue[Math.min(index, queue.length - 1)]!;
      index += 1;
      return Promise.resolve(answer);
    },
  };
}

const noPause = () => Promise.resolve();

describe('parsePickStart', () => {
  it('keeps the job id and reads the state', () => {
    expect(parsePickStart({ id: 'p1', state: 'waiting' })).toEqual({ id: 'p1', state: 'waiting' });
  });

  it('refuses an answer without an id: nothing could be polled', () => {
    expect(() => parsePickStart({ state: 'waiting' })).toThrow();
  });
});

describe('parsePickStatus', () => {
  it('reads all four states and the path of a done job', () => {
    expect(parsePickStatus({ id: 'p1', state: 'done', path: 'D:\\picked', message: 'ok' })).toEqual({
      id: 'p1',
      state: 'done',
      path: 'D:\\picked',
      message: 'ok',
    });
    expect(parsePickStatus({ id: 'p1', state: 'cancelled' }).state).toBe('cancelled');
  });

  it('treats a state this build does not know as failed, not as waiting forever', () => {
    expect(parsePickStatus({ id: 'p1', state: 'opening' }).state).toBe('failed');
  });
});

describe('pickWorkspaceFolder', () => {
  it('polls through waiting and resolves with the chosen path', async () => {
    const fake = transport([
      status({ state: 'waiting' }),
      status({ state: 'waiting' }),
      status({ state: 'done', path: 'D:\\picked' }),
    ]);
    await expect(pickWorkspaceFolder('  D:\\h  ', fake, { intervalMs: 0, timeoutMs: 500 }, noPause))
      .resolves.toBe('D:\\picked');
    // The start folder is trimmed once, here, so the server never sees padding.
    expect(fake.starts).toEqual(['D:\\h']);
  });

  it('resolves null when the person cancels', async () => {
    const fake = transport([status({ state: 'cancelled' })]);
    await expect(pickWorkspaceFolder('', fake, { intervalMs: 0, timeoutMs: 500 }, noPause)).resolves.toBeNull();
  });

  it('rejects with the server sentence when the chooser fails', async () => {
    const fake = transport([status({ state: 'failed', message: '这个进程所在的系统没有可用的文件夹对话框' })]);
    await expect(pickWorkspaceFolder('', fake, { intervalMs: 0, timeoutMs: 500 }, noPause)).rejects.toThrow(
      '这个进程所在的系统没有可用的文件夹对话框',
    );
  });

  it('gives up rather than polling a dialog nobody will answer', async () => {
    const fake = transport([status({ state: 'waiting' })]);
    await expect(pickWorkspaceFolder('', fake, { intervalMs: 0, timeoutMs: 0 }, noPause)).rejects.toThrow(
      'did not answer in time',
    );
  });
});
