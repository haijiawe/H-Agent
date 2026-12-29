// The plugin market inside Settings > Plugins.
//
// Two halves, one panel:
// - installed bundles, read from the CLI-owned `<dataDir>/market`;
// - index results, searched against an index URL the operator typed.
//
// There is deliberately no built-in store and no account: the index is an
// operator input, installs only write files, and a bundle is never executed by
// the server. Removing a bundle is irreversible from this panel, so it needs a
// second click; an edited file makes the server refuse instead of deleting it.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { t as ui } from '../../i18n';
import { DeveloperNav, type DeveloperSection } from './DeveloperNav';
import type {
  MarketBundle,
  MarketMutationReply,
  MarketReport,
  MarketSearchReply,
} from '../../api/control/market';

export interface MarketClient {
  market(): Promise<MarketReport>;
  searchMarket(request: { index: string; query: string }): Promise<MarketSearchReply>;
  installMarket(request: { index: string; name: string; force?: boolean }): Promise<MarketMutationReply>;
  removeMarket(name: string): Promise<MarketMutationReply>;
  rollbackMarket(name: string, snapshotId?: string): Promise<MarketMutationReply>;
}

function rollbackStateKey(name: string, snapshotId?: string): string {
  return snapshotId === undefined ? name : `${name}#${snapshotId}`;
}

function rollbackBusyKey(name: string, snapshotId?: string): string {
  return snapshotId === undefined ? `rollback:${name}` : `rollback:${name}:${snapshotId}`;
}

function messageOf(value: unknown): string {
  return value instanceof Error ? value.message : String(value);
}

function sizeLabel(bytes: number): string {
  if (bytes <= 0) return '';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function bundleKey(bundle: MarketBundle): string {
  return `${bundle.name}@${bundle.version}`;
}

function kindLabel(kind: string): string {
  if (kind === 'plugin') return ui('market.kind.plugin');
  if (kind === 'skill') return ui('market.kind.skill');
  if (kind === 'workbench') return ui('market.kind.workbench');
  return kind;
}

function signatureLabel(status: string): string {
  switch (status) {
    case 'verified':
      return ui('market.signature.verified');
    case 'unsigned':
      return ui('market.signature.unsigned');
    case 'unknown-key':
      return ui('market.signature.unknown-key');
    case 'no-keyring':
      return ui('market.signature.no-keyring');
    case 'unusable-keyring':
      return ui('market.signature.unusable-keyring');
    case 'invalid':
      return ui('market.signature.invalid');
    default:
      return status;
  }
}

function signatureWarn(status: string): boolean {
  return status !== '' && status !== 'verified' && status !== 'unsigned';
}

/** Where a row came from: author, homepage, index source and a short digest. */
function BundleOrigin({ bundle }: { bundle: MarketBundle }) {
  const bits: string[] = [];
  if (bundle.author !== '') bits.push(ui('market.author', { v1: bundle.author }));
  if (bundle.homepage !== '') bits.push(ui('market.homepage', { v1: bundle.homepage }));
  if (bundle.source !== '') bits.push(ui('market.source', { v1: bundle.source }));
  if (bundle.sha256 !== '') {
    bits.push(ui('market.digest', { v1: bundle.sha256.slice(0, 12) }));
  }
  if (bits.length === 0) return null;
  return (
    <div className="settings-market-origin">
      {bits.map((bit, position) => (
        <span
          key={`${position}:${bit}`}
          className="settings-market-meta"
          title={bit.includes(bundle.sha256.slice(0, 12)) ? bundle.sha256 : undefined}
        >
          {bit}
        </span>
      ))}
    </div>
  );
}

/** Kind and signature status tags shared by index rows and installed rows. */
function BundleTags({ bundle }: { bundle: MarketBundle }) {
  const kind = kindLabel(bundle.kind);
  return (
    <>
      {kind === '' ? null : <span className="settings-market-tag">{kind}</span>}
      {bundle.signatureStatus === '' ? null : (
        <span
          className={
            signatureWarn(bundle.signatureStatus)
              ? 'settings-market-tag is-warn'
              : 'settings-market-tag'
          }
          title={
            bundle.signedBy === ''
              ? undefined
              : ui('market.signedBy', { v1: bundle.signedBy })
          }
        >
          {signatureLabel(bundle.signatureStatus)}
        </span>
      )}
    </>
  );
}

export function MarketSection({
  client,
  onChanged,
  onOpenSection,
  embedded = false,
  showNav = true,
}: {
  client: MarketClient;
  onChanged?: () => void;
  onOpenSection?: (section: DeveloperSection) => void;
  /** The settings section already carries the title and lead. */
  embedded?: boolean;
  /** Embedded copies inside Plugins do not need the developer jump row. */
  showNav?: boolean;
}) {
  const [report, setReport] = useState<MarketReport | null>(null);
  const [results, setResults] = useState<MarketSearchReply | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [index, setIndex] = useState('');
  const [query, setQuery] = useState('');
  const [removing, setRemoving] = useState<string | null>(null);
  const [rollingBack, setRollingBack] = useState<string | null>(null);
  const [upgrading, setUpgrading] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const busyRef = useRef<string | null>(null);
  const live = useRef(true);
  const installedVersions = useMemo(() => {
    const map = new Map<string, string>();
    for (const bundle of report?.bundles ?? []) map.set(bundle.name, bundle.version);
    return map;
  }, [report]);

  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);

  useEffect(() => {
    if (copied === null) return;
    const timer = window.setTimeout(() => setCopied(null), 1600);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const start = (key: string): boolean => {
    if (busyRef.current !== null) return false;
    busyRef.current = key;
    setBusy(key);
    setError(null);
    setNotice(null);
    return true;
  };

  const copyCommand = async (command: string) => {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(command);
    } catch {
      setError(ui('market.dev.copyFailed'));
    }
  };

  const finish = (): void => {
    busyRef.current = null;
    setBusy(null);
  };

  const load = useCallback(async (): Promise<void> => {
    setError(null);
    try {
      const next = await client.market();
      if (!live.current) return;
      setReport(next);
    } catch (problem: unknown) {
      if (live.current) setError(messageOf(problem));
    }
  }, [client]);

  useEffect(() => {
    void load();
  }, [load]);

  const refresh = async (): Promise<void> => {
    if (!start('load')) return;
    try {
      await load();
    } finally {
      finish();
    }
  };

  const search = async (): Promise<void> => {
    const indexUrl = index.trim();
    const needle = query.trim();
    if (indexUrl === '') {
      setError(ui('market.indexRequired'));
      return;
    }
    if (needle === '') {
      setError(ui('market.queryRequired'));
      return;
    }
    if (!start('search')) return;
    try {
      const next = await client.searchMarket({ index: indexUrl, query: needle });
      if (!live.current) return;
      setResults(next);
      setNotice(ui('market.searchDone', { v1: next.bundles.length }));
    } catch (problem: unknown) {
      if (live.current) setError(messageOf(problem));
    } finally {
      if (live.current) finish();
      else busyRef.current = null;
    }
  };

  const install = async (bundle: MarketBundle, force = false): Promise<void> => {
    const indexUrl = index.trim();
    if (indexUrl === '') {
      setError(ui('market.indexRequired'));
      return;
    }
    const key = `install:${bundleKey(bundle)}`;
    if (force && upgrading !== key) {
      // Replacing an installed bundle is destructive; the first click only
      // arms the confirmation and names what a failure would leave behind.
      setUpgrading(key);
      setRemoving(null);
      setRollingBack(null);
      setNotice(
        ui('market.upgradeConfirm', {
          v1: installedVersions.get(bundle.name) ?? '',
          v2: bundle.version,
        }),
      );
      return;
    }
    setUpgrading(null);
    if (!start(key)) return;
    try {
      const request = force
        ? { index: indexUrl, name: bundleKey(bundle), force: true }
        : { index: indexUrl, name: bundleKey(bundle) };
      const reply = await client.installMarket(request);
      if (!live.current) return;
      setNotice(reply.message);
      setRemoving(null);
      setRollingBack(null);
      await load();
      onChanged?.();
    } catch (problem: unknown) {
      if (!live.current) return;
      const message = messageOf(problem);
      // A failed replacement keeps the old version on disk; re-read so the
      // installed list shows what is actually there, not what was attempted.
      // `load` clears any old error first, so the failure is set again after.
      await load();
      if (live.current) setError(message);
    } finally {
      if (live.current) finish();
      else busyRef.current = null;
    }
  };

  const rollback = async (
    bundle: MarketBundle,
    snapshotId?: string,
    version?: string,
  ): Promise<void> => {
    const stateKey = rollbackStateKey(bundle.name, snapshotId);
    if (rollingBack !== stateKey) {
      setRollingBack(stateKey);
      setRemoving(null);
      setUpgrading(null);
      setNotice(
        ui('market.rollbackConfirm', {
          v1: version ?? bundle.previousVersion,
          v2: bundle.version,
        }),
      );
      return;
    }
    setRollingBack(null);
    const key = rollbackBusyKey(bundle.name, snapshotId);
    if (!start(key)) return;
    try {
      const reply =
        snapshotId === undefined
          ? await client.rollbackMarket(bundle.name)
          : await client.rollbackMarket(bundle.name, snapshotId);
      if (!live.current) return;
      setNotice(reply.message);
      await load();
      onChanged?.();
    } catch (problem: unknown) {
      if (!live.current) return;
      const message = messageOf(problem);
      await load();
      if (live.current) setError(message);
    } finally {
      if (live.current) finish();
      else busyRef.current = null;
    }
  };

  const remove = async (bundle: MarketBundle): Promise<void> => {
    if (removing !== bundle.name) {
      setRemoving(bundle.name);
      setRollingBack(null);
      setUpgrading(null);
      setNotice(ui('market.removeConfirm', { v1: bundle.name }));
      return;
    }
    setRemoving(null);
    const key = `remove:${bundle.name}`;
    if (!start(key)) return;
    try {
      const reply = await client.removeMarket(bundle.name);
      if (!live.current) return;
      setNotice(reply.message);
      await load();
      onChanged?.();
    } catch (problem: unknown) {
      if (live.current) setError(messageOf(problem));
    } finally {
      if (live.current) finish();
      else busyRef.current = null;
    }
  };

  const installedRows = report?.bundles ?? [];
  const resultRows = results?.bundles ?? [];

  return (
    <section
      className={`settings-market${embedded ? ' is-embedded' : ''}`}
      aria-label={ui('market.title')}
      aria-busy={busy !== null}
    >
      {embedded ? null : (
        <header className="settings-admin-head">
          <div>
            <h3>{ui('market.title')}</h3>
            <p>{ui('market.lead')}</p>
          </div>
        </header>
      )}

      {error === null ? null : (
        <p className="banner banner-error" role="alert">{error}</p>
      )}
      {notice === null ? null : <p className="settings-note" role="status">{notice}</p>}

      {embedded && showNav ? <DeveloperNav active="market" onOpen={onOpenSection} /> : null}

      <div className="settings-admin-toolbar settings-market-toolbar">
        <div className="settings-admin-stats">
          <span className="settings-admin-stat">
            <strong>{installedRows.length}</strong>
            <small>{ui('market.installedCount')}</small>
          </span>
        </div>
        <div className="settings-admin-root">
          <span>{ui('market.root')}</span>
          <code title={report?.root ?? ''}>{report?.root ?? ui('market.notLoaded')}</code>
        </div>
        <button
          type="button"
          className="button settings-admin-refresh"
          onClick={() => void refresh()}
          disabled={busy !== null}
        >
          {busy === 'load' ? ui('cap.loading') : ui('market.refresh')}
        </button>
      </div>

      <div className="settings-market-search">
        <label className="settings-market-field">
          <span>{ui('market.index')}</span>
          <input
            type="url"
            value={index}
            placeholder="https://example.com/index.json"
            onChange={(event) => setIndex(event.target.value)}
            disabled={busy !== null}
          />
        </label>
        <label className="settings-market-field">
          <span>{ui('market.query')}</span>
          <input
            type="search"
            value={query}
            placeholder={ui('market.queryPlaceholder')}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') void search();
            }}
            disabled={busy !== null}
          />
        </label>
        <button
          type="button"
          className="button settings-admin-primary"
          onClick={() => void search()}
          disabled={busy !== null || index.trim() === '' || query.trim() === ''}
        >
          {busy === 'search' ? ui('cap.loading') : ui('market.search')}
        </button>
      </div>
      <p className="settings-admin-hint">{ui('market.boundary')}</p>

      <div className="settings-market-develop" data-testid="settings-market-develop">
        <div className="settings-market-develop-copy">
          <strong>{ui('market.dev.title')}</strong>
          <p>{ui('market.dev.lead')}</p>
        </div>
        <div className="settings-market-develop-commands">
          <button
            type="button"
            className="settings-market-command"
            onClick={() => void copyCommand('h-agent plugin new hello')}
          >
            <code>h-agent plugin new hello</code>
            <span>{copied === 'h-agent plugin new hello' ? ui('market.dev.copied') : ui('market.dev.copy')}</span>
          </button>
          <button
            type="button"
            className="settings-market-command"
            onClick={() => void copyCommand(`h-agent plugin call hello hello --args '{"name":"world"}'`)}
          >
            <code>{`h-agent plugin call hello hello --args '{"name":"world"}'`}</code>
            <span>
              {copied === `h-agent plugin call hello hello --args '{"name":"world"}'`
                ? ui('market.dev.copied')
                : ui('market.dev.copy')}
            </span>
          </button>
        </div>
        <p className="settings-admin-hint">{ui('market.dev.boundary')}</p>
      </div>

      {results === null ? null : (
        <div className="settings-market-block">
          <h4>{ui('market.resultsTitle')}</h4>
          {resultRows.length === 0 ? (
            <p className="settings-admin-empty">{ui('market.noResults')}</p>
          ) : (
            <ul className="settings-market-list">
              {resultRows.map((bundle) => {
                const key = bundleKey(bundle);
                const installedVersion = installedVersions.get(bundle.name);
                const already = installedVersion === bundle.version;
                const canUpgrade = installedVersion !== undefined && !already;
                const installBusy = busy === `install:${key}`;
                return (
                  <li key={key} className="settings-market-row">
                    <div className="settings-market-row-main">
                      <strong>{bundle.name}</strong>
                      <span className="settings-market-version mo-mono">{bundle.version}</span>
                      <BundleTags bundle={bundle} />
                      {bundle.platform === '' ? null : (
                        <span className="settings-market-tag">{bundle.platform}</span>
                      )}
                      {bundle.fitsThisHost ? null : (
                        <span className="settings-market-tag is-warn">{ui('market.otherPlatform')}</span>
                      )}
                    </div>
                    {bundle.description === '' ? null : (
                      <p className="settings-market-copy">{bundle.description}</p>
                    )}
                    <BundleOrigin bundle={bundle} />
                    <div className="settings-market-row-actions">
                      {sizeLabel(bundle.size) === '' ? null : (
                        <span className="settings-market-meta">{sizeLabel(bundle.size)}</span>
                      )}
                      <button
                        type="button"
                        className={
                          canUpgrade && upgrading === `install:${key}`
                            ? 'button settings-market-install is-confirming'
                            : 'button settings-market-install'
                        }
                        disabled={busy !== null || already || !bundle.fitsThisHost}
                        onClick={() => void install(bundle, canUpgrade)}
                      >
                        {already
                          ? ui('market.installed')
                          : installBusy
                            ? ui('cap.loading')
                            : canUpgrade
                              ? upgrading === `install:${key}`
                                ? ui('market.upgradeConfirmButton')
                                : ui('market.upgrade')
                              : ui('market.install')}
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}

      <div className="settings-market-block">
        <h4>{ui('market.installedTitle')}</h4>
        {report === null ? (
          <div className="settings-admin-empty-state">
            <div className="settings-admin-empty-copy">
              <strong>{ui('market.notLoaded')}</strong>
              <p>{ui('market.notLoadedHint')}</p>
            </div>
            <button type="button" className="button settings-admin-primary" onClick={() => void load()}>
              {ui('market.load')}
            </button>
          </div>
        ) : installedRows.length === 0 ? (
          <p className="settings-admin-empty">{ui('market.empty')}</p>
        ) : (
          <ul className="settings-market-list">
            {installedRows.map((bundle) => (
              <li key={bundle.name} className="settings-market-row">
                <div className="settings-market-row-main">
                  <strong>{bundle.name}</strong>
                  <span className="settings-market-version mo-mono">{bundle.version}</span>
                  <BundleTags bundle={bundle} />
                  {bundle.installedAt === '' ? null : (
                    <span className="settings-market-meta">{bundle.installedAt}</span>
                  )}
                </div>
                <code className="settings-market-path">{bundle.path}</code>
                <BundleOrigin bundle={bundle} />
                {bundle.previousVersion === '' ? null : (
                  <p className="settings-market-meta">
                    {ui('market.previous', { v1: bundle.previousVersion })}
                  </p>
                )}
                {(bundle.history ?? []).length > 1 ? (
                  <div className="settings-market-history">
                    <span className="settings-market-meta">
                      {ui('market.history', { v1: (bundle.history ?? []).length })}
                    </span>
                    {(bundle.history ?? []).slice(1).map((entry) => {
                      const stateKey = rollbackStateKey(bundle.name, entry.id);
                      return (
                        <button
                          key={entry.id}
                          type="button"
                          className={
                            rollingBack === stateKey
                              ? 'button settings-market-rollback is-confirming'
                              : 'button settings-market-rollback'
                          }
                          disabled={busy !== null}
                          onClick={() => void rollback(bundle, entry.id, entry.version)}
                        >
                          {busy === rollbackBusyKey(bundle.name, entry.id)
                            ? ui('cap.loading')
                            : rollingBack === stateKey
                              ? ui('market.rollbackConfirmButton')
                              : ui('market.rollbackTo', { v1: entry.version })}
                        </button>
                      );
                    })}
                  </div>
                ) : null}
                <div className="settings-market-row-actions">
                  {bundle.files > 0 ? (
                    <span className="settings-market-meta">
                      {ui('market.files', { v1: bundle.files })}
                    </span>
                  ) : null}
                  {bundle.previousVersion === '' ? null : (
                    <button
                      type="button"
                      className={
                        rollingBack === bundle.name
                          ? 'button settings-market-rollback is-confirming'
                          : 'button settings-market-rollback'
                      }
                      disabled={busy !== null}
                      onClick={() => void rollback(bundle)}
                    >
                      {busy === rollbackBusyKey(bundle.name)
                        ? ui('cap.loading')
                        : rollingBack === bundle.name
                          ? ui('market.rollbackConfirmButton')
                          : ui('market.rollback')}
                    </button>
                  )}
                  <button
                    type="button"
                    className={
                      removing === bundle.name
                        ? 'button settings-market-remove is-confirming'
                        : 'button settings-market-remove'
                    }
                    disabled={busy !== null}
                    onClick={() => void remove(bundle)}
                  >
                    {busy === `remove:${bundle.name}`
                      ? ui('cap.loading')
                      : removing === bundle.name
                        ? ui('market.removeConfirmButton')
                        : ui('market.remove')}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
