// The evidence strip is collapsed by default. These tests pin that the reader
// has to open it, and that opening it shows the same log-derived facts rather
// than a second, prettier set of numbers.
import { afterEach, describe, expect, it } from 'vitest';
import type { Plan } from '../../state/session/plan';
import type { TurnChangeFile } from '../../state/transcript/turnChanges';
import { interact, mount } from '../../test/render';
import { WorkSurfaceDetails } from './WorkSurfaceDetails';

const plan: Plan = {
  seq: 7,
  items: [
    { text: '读现有接口', status: 'completed' },
    { text: '接上保存按钮', status: 'in_progress' },
  ],
};

const files: TurnChangeFile[] = [
  { path: 'web/src/App.tsx', added: 12, removed: 3, ranges: [], coarse: false, cut: false, writes: 1 },
];

afterEach(() => {
  document.body.innerHTML = '';
});

describe('WorkSurfaceDetails', () => {
  it('starts collapsed and opens to plan, files, and context', () => {
    const mounted = mount(
      <WorkSurfaceDetails
        plan={plan}
        files={files}
        addedLines={12}
        removedLines={3}
        workspace="haijiawe-master"
        workspacePath="E:\\GitHub\\我的项目\\haijiawe-master"
        workbench="通用"
        model="deepseek-v4"
        blocksLabel={null}
      />,
    );

    const details = mounted.container.querySelector('details');
    expect(details).not.toBeNull();
    expect(details?.open).toBe(false);
    // The plan strip above this strip owns the progress count; the collapsed
    // evidence strip only promises files and context.
    expect(mounted.container.textContent).not.toContain('进展 1/2');
    expect(mounted.container.textContent).toContain('改动 1');
    expect(mounted.container.textContent).toContain('上下文 3');

    interact(() => {
      if (details !== null) details.open = true;
      details?.dispatchEvent(new Event('toggle'));
    });
    expect(details?.open).toBe(true);
    expect(mounted.container.textContent).toContain('读现有接口');
    expect(mounted.container.textContent).toContain('接上保存按钮');
    expect(mounted.container.textContent).toContain('web/src/App.tsx');
    expect(mounted.container.textContent).toContain('haijiawe-master');
    expect(mounted.container.textContent).toContain('deepseek-v4');

    mounted.unmount();
  });

  it('says what is absent instead of drawing empty rows', () => {
    const mounted = mount(
      <WorkSurfaceDetails
        plan={null}
        files={[]}
        addedLines={0}
        removedLines={0}
        workspace=""
        workspacePath=""
        workbench="通用"
        model=""
        blocksLabel={null}
      />,
    );

    expect(mounted.container.textContent).toContain('这个会话还没有写下计划');
    expect(mounted.container.textContent).toContain('本轮没有可逐文件查看的改动');
    expect(mounted.container.textContent).toContain('上下文 3');
    mounted.unmount();
  });
});
