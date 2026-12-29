// The market panel is the only place in Settings that installs or removes a
// plugin bundle. These tests hold the two contracts that matter: searching an
// index is an explicit operator action, and uninstalling needs a second click
// because the server will refuse an edited file rather than lose it.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { interact, mount, typeInto, waitFor, type Mounted } from '../../test/render';
import { MarketSection, type MarketClient } from './MarketSection';
import type { MarketBundle } from '../../api/control/market';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function bundle(name: string, version: string, extra: Partial<MarketBundle> = {}): MarketBundle {
  return {
    name,
    version,
    description: '',
    tarball: '',
    size: 0,
    platform: '',
    fitsThisHost: true,
    installedAt: '',
    files: 0,
    path: '',
    sha256: '',
    author: '',
    homepage: '',
    kind: '',
    source: '',
    signedBy: '',
    signatureStatus: '',
    previousVersion: '',
    ...extra,
  };
}

function stub(overrides: Partial<MarketClient> = {}): MarketClient {
  return {
    market: vi.fn(async () => ({
      root: 'D:\\data\\market',
      bundles: [bundle('alpha', '1.0.0', {
        installedAt: '2026-12-12T00:00:00Z',
        files: 3,
        path: 'D:\\data\\market\\bundles\\alpha',
      })],
    })),
    searchMarket: vi.fn(async () => ({
      query: 'beta',
      host: 'windows/amd64',
      bundles: [bundle('beta', '1.1.0', { description: 'Newer beta', size: 2048 })],
    })),
    installMarket: vi.fn(async (request) => ({
      name: request.name,
      version: '1.1.0',
      message: 'alpha 1.1.0 installed',
    })),
    removeMarket: vi.fn(async (name) => ({
      name,
      version: '1.0.0',
      message: `${name} 1.0.0 removed`,
    })),
    rollbackMarket: vi.fn(async (name) => ({
      name,
      version: '0.9.0',
      message: `${name} 0.9.0 restored (rolled back from 1.0.0)`,
    })),
    ...overrides,
  };
}

function button(container: HTMLElement, label: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll('button')).find(
    (node) => (node.textContent || '').trim() === label,
  );
  if (found === undefined) throw new Error(`no button: ${label}`);
  return found;
}

describe('MarketSection', () => {
  it('reads installed bundles and shows their version, files and root', async () => {
    live = mount(<MarketSection client={stub()} />);
    await waitFor(() => live!.container.querySelector('.settings-market-row') !== null);
    expect(live.container.textContent).toContain('alpha');
    expect(live.container.textContent).toContain('1.0.0');
    expect(live.container.textContent).toContain('D:\\data\\market');
    expect(live.container.textContent).toContain('3');
  });

  it('searches only after an index URL and a query are supplied', async () => {
    const searchSpy = vi.fn(async () => ({
      query: 'beta',
      host: 'windows/amd64',
      bundles: [bundle('beta', '1.1.0', { description: 'Newer beta', size: 2048 })],
    }));
    const client: MarketClient = { ...stub(), searchMarket: searchSpy };
    live = mount(<MarketSection client={client} />);
    await waitFor(() => live!.container.querySelector('.settings-market-row') !== null);

    const inputs = Array.from(live!.container.querySelectorAll('input'));
    expect(inputs).toHaveLength(2);
    const search = button(live!.container, '搜索');
    expect(search.disabled).toBe(true);

    typeInto(inputs[0]!, 'https://example.com/index.json');
    typeInto(inputs[1]!, 'beta');
    await waitFor(() => !button(live!.container, '搜索').disabled);
    interact(() => button(live!.container, '搜索').click());

    await waitFor(() => searchSpy.mock.calls.length === 1);
    expect(searchSpy).toHaveBeenCalledWith({
      index: 'https://example.com/index.json',
      query: 'beta',
    });
    await waitFor(() => live!.container.textContent?.includes('Newer beta') === true);
  });

  it('installs with the exact name@version and refreshes the installed list', async () => {
    const load = vi.fn(async () => ({
      root: 'D:\\data\\market',
      bundles: [bundle('alpha', '1.0.0')],
    }));
    const install = vi.fn(async (request: { name: string }) => ({
      name: request.name,
      version: '1.1.0',
      message: 'beta 1.1.0 installed',
    }));
    const client: MarketClient = { ...stub(), market: load, installMarket: install };
    live = mount(<MarketSection client={client} />);
    await waitFor(() => live!.container.querySelector('.settings-market-row') !== null);

    const inputs = Array.from(live.container.querySelectorAll('input'));
    typeInto(inputs[0]!, 'https://example.com/index.json');
    typeInto(inputs[1]!, 'beta');
    await waitFor(() => !button(live!.container, '搜索').disabled);
    interact(() => button(live!.container, '搜索').click());
    await waitFor(() => live!.container.textContent?.includes('Newer beta') === true);

    const installButton = button(live!.container, '安装');
    interact(() => installButton.click());
    await waitFor(() => install.mock.calls.length === 1);
    expect(install).toHaveBeenCalledWith({
      index: 'https://example.com/index.json',
      name: 'beta@1.1.0',
    });
    await waitFor(() => load.mock.calls.length >= 2);
  });

  it('removes only after the second confirming click', async () => {
    const remove = vi.fn(async (name: string) => ({
      name,
      version: '1.0.0',
      message: `${name} 1.0.0 removed`,
    }));
    const client: MarketClient = { ...stub(), removeMarket: remove };
    live = mount(<MarketSection client={client} />);
    await waitFor(() => live!.container.querySelector('.settings-market-row') !== null);

    interact(() => button(live!.container, '卸载').click());
    expect(remove).not.toHaveBeenCalled();
    expect(button(live!.container, '确认卸载')).toBeTruthy();

    interact(() => button(live!.container, '确认卸载').click());
    await waitFor(() => remove.mock.calls.length === 1);
    expect(remove).toHaveBeenCalledWith('alpha');
  });

  it('shows where a bundle came from and how its signature verified', async () => {
    const client = stub({
      market: vi.fn(async () => ({
        root: 'D:\\data\\market',
        bundles: [
          bundle('alpha', '1.1.0', {
            author: 'Acme',
            homepage: 'https://example.com/alpha',
            kind: 'plugin',
            source: 'https://example.com/index.json',
            signedBy: 'acme-key',
            signatureStatus: 'verified',
            previousVersion: '1.0.0',
            sha256: 'abcdef1234567890abcdef',
          }),
        ],
      })),
      searchMarket: vi.fn(async () => ({
        query: 'beta',
        host: 'windows/amd64',
        bundles: [
          bundle('beta', '1.1.0', {
            author: 'Beta Labs',
            kind: 'skill',
            signedBy: 'rogue-key',
            signatureStatus: 'unknown-key',
            sha256: '1234567890abcdef',
          }),
        ],
      })),
    });
    live = mount(<MarketSection client={client} />);
    await waitFor(() => live!.container.textContent?.includes('签名已验证') === true);
    const text = live!.container.textContent ?? '';
    expect(text).toContain('插件');
    expect(text).toContain('作者 Acme');
    expect(text).toContain('主页 https://example.com/alpha');
    expect(text).toContain('来源 https://example.com/index.json');
    expect(text).toContain('SHA-256 abcdef123456');
    expect(text).toContain('可回滚到 1.0.0');

    const inputs = Array.from(live!.container.querySelectorAll('input'));
    typeInto(inputs[0]!, 'https://example.com/index.json');
    typeInto(inputs[1]!, 'beta');
    await waitFor(() => !button(live!.container, '搜索').disabled);
    interact(() => button(live!.container, '搜索').click());
    await waitFor(() => live!.container.textContent?.includes('未知签名密钥') === true);
    const withResults = live!.container.textContent ?? '';
    expect(withResults).toContain('技能');
    expect(withResults).toContain('作者 Beta Labs');
    expect(withResults).toContain('SHA-256 1234567890ab');
  });

  it('rolls back to the previous version only after the second confirming click', async () => {
    const rollback = vi.fn(async (name: string) => ({
      name,
      version: '0.9.0',
      message: `${name} 0.9.0 restored (rolled back from 1.0.0)`,
    }));
    const load = vi.fn(async () => ({
      root: 'D:\\data\\market',
      bundles: [bundle('alpha', '1.0.0', { previousVersion: '0.9.0' })],
    }));
    const client: MarketClient = { ...stub(), market: load, rollbackMarket: rollback };
    live = mount(<MarketSection client={client} />);
    await waitFor(() => live!.container.textContent?.includes('回滚到上一版本') === true);

    interact(() => button(live!.container, '回滚到上一版本').click());
    expect(rollback).not.toHaveBeenCalled();
    expect(button(live!.container, '确认回滚')).toBeTruthy();
    expect(live!.container.textContent).toContain('再点一次“确认回滚”');

    interact(() => button(live!.container, '确认回滚').click());
    await waitFor(() => rollback.mock.calls.length === 1);
    expect(rollback).toHaveBeenCalledWith('alpha');
    await waitFor(() => live!.container.textContent?.includes('0.9.0 restored') === true);
    expect(load.mock.calls.length).toBeGreaterThanOrEqual(2);
  });

  it('rolls back to an older kept snapshot by its id after confirmation', async () => {
    const rollback = vi.fn(async (name: string, snapshotId?: string) => ({
      name,
      version: '0.8.0',
      message: `${name} 0.8.0 restored via ${snapshotId ?? 'newest'}`,
    }));
    const load = vi.fn(async () => ({
      root: 'D:\\data\\market',
      bundles: [
        bundle('alpha', '1.0.0', {
          previousVersion: '0.9.0',
          history: [
            { id: '0002', version: '0.9.0', replacedAt: '', replacedBy: '1.0.0' },
            { id: '0001', version: '0.8.0', replacedAt: '', replacedBy: '0.9.0' },
          ],
        }),
      ],
    }));
    const client: MarketClient = { ...stub(), market: load, rollbackMarket: rollback };
    live = mount(<MarketSection client={client} />);
    await waitFor(() => live!.container.textContent?.includes('保留 2 个历史版本') === true);

    interact(() => button(live!.container, '回滚到 0.8.0').click());
    expect(rollback).not.toHaveBeenCalled();
    expect(button(live!.container, '确认回滚')).toBeTruthy();

    interact(() => button(live!.container, '确认回滚').click());
    await waitFor(() => rollback.mock.calls.length === 1);
    expect(rollback).toHaveBeenCalledWith('alpha', '0001');
    await waitFor(() => live!.container.textContent?.includes('via 0001') === true);
  });

  it('forces an upgrade only after confirmation and resyncs when it fails', async () => {
    const load = vi.fn(async () => ({
      root: 'D:\\data\\market',
      bundles: [bundle('alpha', '1.0.0')],
    }));
    const install = vi
      .fn(async (_request: { index: string; name: string; force?: boolean }) => ({
        name: 'alpha',
        version: '1.1.0',
        message: 'alpha 1.1.0 installed',
      }))
      .mockRejectedValueOnce(new Error('checksum mismatch (previous version 1.0.0 kept unchanged)'));
    const searchMarket = vi.fn(async () => ({
      query: 'alpha',
      host: 'windows/amd64',
      bundles: [bundle('alpha', '1.1.0', { description: 'Newer alpha', size: 2048 })],
    }));
    const client: MarketClient = {
      ...stub(),
      market: load,
      searchMarket,
      installMarket: install,
    };
    live = mount(<MarketSection client={client} />);
    await waitFor(() => live!.container.querySelector('.settings-market-row') !== null);

    const inputs = Array.from(live!.container.querySelectorAll('input'));
    typeInto(inputs[0]!, 'https://example.com/index.json');
    typeInto(inputs[1]!, 'alpha');
    await waitFor(() => !button(live!.container, '搜索').disabled);
    interact(() => button(live!.container, '搜索').click());
    await waitFor(() => {
      const upgrade = Array.from(live!.container.querySelectorAll('button')).find(
        (node) => (node.textContent || '').trim() === '升级并替换',
      );
      return upgrade !== undefined && !upgrade.disabled;
    });

    interact(() => button(live!.container, '升级并替换').click());
    expect(install).not.toHaveBeenCalled();
    expect(live!.container.textContent).toContain('确认升级');
    interact(() => button(live!.container, '确认升级').click());
    await waitFor(() => install.mock.calls.length === 1);
    expect(install).toHaveBeenCalledWith({
      index: 'https://example.com/index.json',
      name: 'alpha@1.1.0',
      force: true,
    });
    await waitFor(() => live!.container.textContent?.includes('previous version 1.0.0 kept unchanged') === true);
    const loadsAfterFailure = load.mock.calls.length;
    expect(loadsAfterFailure).toBeGreaterThanOrEqual(2);
    expect(live!.container.textContent).toContain('1.0.0');
  });

  it('shows the plugin scaffold and jumps to the skills panel', async () => {
    const open = vi.fn();
    live = mount(<MarketSection embedded client={stub()} onOpenSection={open} />);
    await waitFor(() => live!.container.querySelector('.settings-market-row') !== null);

    expect(live.container.querySelector('[data-testid="settings-market-develop"]')?.textContent)
      .toContain('h-agent plugin new hello');
    interact(() =>
      (live!.container.querySelector('[data-testid="settings-developer-skills"]') as HTMLElement).click(),
    );
    expect(open).toHaveBeenCalledWith('skills');
  });
});



