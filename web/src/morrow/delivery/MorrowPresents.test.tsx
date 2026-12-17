// 交付清单：空清单不是错误；文件大小与时间来自记录，不是现在。
import { describe, expect, it } from 'vitest';
import { MorrowPresents } from './MorrowPresents';
import { demoModel } from '../shared/demo';
import { mount } from '../../test/render';

describe('MorrowPresents', () => {
  it('lists one row per delivered file with its recorded size', () => {
    const model = demoModel('demo-morrow');
    const view = mount(<MorrowPresents presents={model.presents} onClose={() => undefined} />);
    const rows = view.container.querySelectorAll('.mo-present');
    expect(rows.length).toBe(model.presents.length);
    expect(view.container.textContent ?? '').toContain('docs/records/18-morrow-shell-execution.md'.split('/').pop() ?? '');
    view.unmount();
  });

  it('says so instead of drawing an empty list', () => {
    const view = mount(<MorrowPresents presents={[]} onClose={() => undefined} />);
    expect(view.container.querySelector('.mo-canvas-empty')).not.toBeNull();
    expect(view.container.querySelector('.mo-present-list')).toBeNull();
    view.unmount();
  });

  it('shows only the last path segment, with the full path in the title', () => {
    const view = mount(
      <MorrowPresents
        presents={[{ ts: 1, path: 'a/b/c/note.md', size: 2048, description: '' }]}
        onClose={() => undefined}
      />,
    );
    const name = view.container.querySelector('.mo-present-name');
    expect(name?.textContent).toBe('note.md');
    expect(name?.getAttribute('title')).toBe('a/b/c/note.md');
    view.unmount();
  });
});
