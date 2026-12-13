import { afterEach, describe, expect, it } from 'vitest';
import { interact, mount, type Mounted } from '../../test/render';
import { DeveloperSection } from './DeveloperSection';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

describe('DeveloperSection', () => {
  it('shows the three copyable recipes and keeps the live control local', () => {
    live = mount(<DeveloperSection />);
    const { container } = live;
    expect(container.querySelector('[data-testid="settings-recipe-tool"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="settings-recipe-plugin"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="settings-recipe-page"]')).not.toBeNull();
    expect(container.textContent).toContain('crates/tool/examples/echo_tool.rs');
    expect(container.textContent).toContain('examples/plugins/hello/');

    const button = [...container.querySelectorAll('button')].find((candidate) =>
      candidate.textContent?.includes('运行一次'),
    );
    expect(button).toBeDefined();
    interact(() => button?.click());
    interact(() => button?.click());
    expect(container.querySelector('output')?.textContent).toContain('2');
  });
});
