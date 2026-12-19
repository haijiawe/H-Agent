// Import MCP servers from another coding tool's user configuration. Kept as
// an inline panel inside the MCP settings block: the scan is local and quick,
// and the operator should see the source path and per-entry skip reason next to
// the servers already configured here.
import { useEffect, useMemo, useState } from 'react';
import { t as ui } from '../../i18n';
import type {
  McpImportReply,
  McpImportRequest,
  McpImportScan,
  McpImportSource,
} from '../../api/control/capabilityAdmin';

export interface McpImportClient {
  scanMcpImports(): Promise<McpImportScan>;
  importMcp(request: McpImportRequest): Promise<McpImportReply>;
}

function targetOf(server: McpImportSource['servers'][number]): string {
  if (server.url) return server.url;
  return server.command.join(' ');
}

function selectable(server: McpImportSource['servers'][number]): boolean {
  return !server.blocked && !server.disabled;
}

export function McpImportPanel({
  client,
  onClose,
  onImported,
}: {
  client: McpImportClient;
  onClose: () => void;
  onImported: (message: string) => void | Promise<void>;
}) {
  const [scan, setScan] = useState<McpImportScan | null>(null);
  const [activeKind, setActiveKind] = useState('');
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reply, setReply] = useState<McpImportReply | null>(null);

  const load = async (): Promise<void> => {
    setBusy(true);
    setError(null);
    setReply(null);
    try {
      const result = await client.scanMcpImports();
      setScan(result);
      setActiveKind((current) => {
        if (result.sources.some((source) => source.kind === current)) return current;
        const preferred =
          result.sources.find(
            (source) => source.state === 'read' && source.servers.some(selectable),
          ) ??
          result.sources.find((source) => source.state === 'read') ??
          result.sources[0];
        return preferred?.kind ?? '';
      });
      const initial = new Set<string>();
      for (const source of result.sources) {
        for (const server of source.servers) {
          if (selectable(server)) initial.add(server.id);
        }
      }
      setSelected(initial);
    } catch (cause: unknown) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    void load();
    // The scan reads files once when the panel opens; refresh is explicit.
  }, []);

  const sources = scan?.sources ?? [];
  const active = useMemo(
    () => sources.find((source) => source.kind === activeKind) ?? null,
    [sources, activeKind],
  );
  const activeIds = active
    ? active.servers.filter(selectable).map((server) => server.id)
    : [];
  const activeSelected = activeIds.filter((id) => selected.has(id));

  const toggle = (id: string): void => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const runImport = async (): Promise<void> => {
    if (!active || activeSelected.length === 0 || busy) return;
    setBusy(true);
    setError(null);
    setReply(null);
    try {
      const result = await client.importMcp({ from: active.kind, ids: activeSelected });
      setReply(result);
      setSelected((current) => {
        const next = new Set(current);
        for (const name of result.imported) {
          for (const server of active.servers) {
            if (server.name === name) next.delete(server.id);
          }
        }
        return next;
      });
      await onImported(result.message);
    } catch (cause: unknown) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section
      className="settings-mcp-import"
      data-testid="settings-mcp-import-panel"
      aria-label={ui('cap.mcp.import.title')}
    >
      <header className="settings-mcp-import-head">
        <div>
          <strong>{ui('cap.mcp.import.title')}</strong>
          <p className="settings-admin-hint">{ui('cap.mcp.import.hint')}</p>
        </div>
        <div className="settings-mcp-import-head-actions">
          <button
            type="button"
            className="button settings-admin-card-action"
            data-testid="settings-mcp-import-rescan"
            disabled={busy}
            onClick={() => void load()}
          >
            {busy ? ui('cap.loading') : ui('cap.mcp.import.rescan')}
          </button>
          <button
            type="button"
            className="button settings-admin-card-action"
            data-testid="settings-mcp-import-close"
            disabled={busy}
            onClick={onClose}
          >
            {ui('关闭')}
          </button>
        </div>
      </header>

      {error ? (
        <p className="settings-mcp-import-error" role="alert">
          {error}
        </p>
      ) : null}

      {sources.length > 0 ? (
        <div className="settings-mcp-import-sources" role="tablist">
          {sources.map((source) => {
            const ready = source.servers.filter(selectable).length;
            return (
              <button
                key={source.kind}
                type="button"
                role="tab"
                aria-selected={source.kind === activeKind}
                className={
                  source.kind === activeKind
                    ? 'settings-mcp-import-source is-active'
                    : 'settings-mcp-import-source'
                }
                data-testid={`settings-mcp-import-source-${source.kind}`}
                disabled={busy}
                onClick={() => {
                  setActiveKind(source.kind);
                  setReply(null);
                  setError(null);
                }}
              >
                <strong>{source.label}</strong>
                <small>
                  {source.state === 'read'
                    ? ui('cap.mcp.import.count', { v1: String(ready) })
                    : source.state === 'missing'
                      ? ui('cap.mcp.import.missing')
                      : ui('cap.mcp.import.unreadable')}
                </small>
              </button>
            );
          })}
        </div>
      ) : null}

      {active ? (
        <div className="settings-mcp-import-body">
          <code className="settings-mcp-import-path">{active.path}</code>
          {active.state === 'missing' ? (
            <p className="settings-admin-empty">{ui('cap.mcp.import.missingHint')}</p>
          ) : active.state !== 'read' ? (
            <p className="settings-mcp-import-error">{active.error}</p>
          ) : active.servers.length === 0 ? (
            <p className="settings-admin-empty">{ui('cap.mcp.import.empty')}</p>
          ) : (
            <ul className="settings-mcp-import-list">
              {active.servers.map((server) => {
                const allowed = selectable(server);
                const detail = allowed
                  ? server.reason
                  : server.blocked
                    ? ui('cap.mcp.import.blocked', { v1: server.reason })
                    : ui('cap.mcp.import.disabled');
                return (
                  <li key={server.id} className={allowed ? '' : 'is-unavailable'}>
                    <label>
                      <input
                        type="checkbox"
                        checked={allowed && selected.has(server.id)}
                        disabled={!allowed || busy}
                        data-testid={`settings-mcp-import-pick-${server.name}`}
                        onChange={() => toggle(server.id)}
                      />
                      <span className="settings-mcp-import-name">
                        <strong>{server.name}</strong>
                        <small>
                          {server.transport}
                          {server.project ? ` · ${server.project}` : ''}
                          {allowed ? ` · ${targetOf(server)}` : ''}
                        </small>
                      </span>
                    </label>
                    {detail ? <small className="settings-mcp-import-reason">{detail}</small> : null}
                  </li>
                );
              })}
            </ul>
          )}

          {active.state === 'read' && active.servers.some(selectable) ? (
            <div className="settings-mcp-import-actions">
              <button
                type="button"
                className="button settings-mcp-import-submit"
                data-testid="settings-mcp-import-submit"
                disabled={busy || activeSelected.length === 0}
                onClick={() => void runImport()}
              >
                {ui('cap.mcp.import.action', { v1: String(activeSelected.length) })}
              </button>
              <small className="settings-admin-hint">{ui('cap.mcp.import.safe')}</small>
            </div>
          ) : null}
        </div>
      ) : null}

      {reply ? (
        <div className="settings-mcp-import-reply" role="status">
          <strong>{reply.message}</strong>
          {reply.imported.length > 0 ? (
            <p>
              {ui('cap.mcp.import.imported', { v1: reply.imported.join('、') })}
            </p>
          ) : null}
          {reply.skipped.length > 0 ? (
            <ul>
              {reply.skipped.map((skip) => (
                <li key={`${skip.name}:${skip.reason}`}>
                  <code>{skip.name}</code> — {skip.reason}
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}