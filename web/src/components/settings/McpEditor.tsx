// The MCP form edits the same fields `h-agent mcp update` writes.
//
// Big-vendor MCP panels converge on the same shape: a list of servers, a
// per-server editor for transport, command/args, env, headers and timeout, and
// an explicit enable switch outside the form. This editor deliberately does not
// touch `oauth`: dropping a token while saving a command would be a silent
// credential loss.
import { useState } from 'react';
import type { McpEntry, McpUpdateRequest } from '../../api/control/capabilityAdmin';
import type { McpDraftSeed } from './capabilityExamples';
import { t as ui } from '../../i18n';

interface Draft {
  name: string;
  transport: string;
  program: string;
  args: string;
  url: string;
  env: string;
  headers: string;
  timeoutMs: string;
  allowedTools: string;
  deniedTools: string;
}

function draftFrom(entry: McpEntry | null, seed?: McpDraftSeed): Draft {
  if (entry === null) {
    return {
      name: seed?.name ?? '',
      transport: seed?.transport ?? '',
      program: seed?.program ?? '',
      args: seed?.args ?? '',
      url: seed?.url ?? '',
      env: seed?.env ?? '',
      headers: seed?.headers ?? '',
      timeoutMs: seed?.timeoutMs ?? '',
      allowedTools: '',
      deniedTools: '',
    };
  }
  return {
    name: entry.name,
    transport: entry.transport === 'stdio' || entry.transport === 'http' ? entry.transport : '',
    program: entry.command[0] ?? '',
    args: entry.command.slice(1).join('\n'),
    url: entry.url,
    env: entry.env.join('\n'),
    headers: Object.entries(entry.headers)
      .map(([key, value]) => `${key}=${value}`)
      .join('\n'),
    timeoutMs: entry.timeoutMs > 0 ? String(entry.timeoutMs) : '',
    allowedTools: entry.allowedTools.join('\n'),
    deniedTools: entry.deniedTools.join('\n'),
  };
}

function lines(value: string): string[] {
  return value
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line !== '');
}

function envPairs(value: string): { pairs?: string[]; error?: string } {
  const pairs: string[] = [];
  for (const line of lines(value)) {
    const index = line.indexOf('=');
    if (index <= 0) {
      return { error: ui('cap.mcp.editor.badEnv', { v1: line }) };
    }
    pairs.push(`${line.slice(0, index).trim()}=${line.slice(index + 1).trim()}`);
  }
  return { pairs };
}

function headerPairs(value: string): { headers?: Record<string, string>; error?: string } {
  const headers: Record<string, string> = {};
  for (const line of lines(value)) {
    const index = line.indexOf('=');
    if (index <= 0) {
      return { error: ui('cap.mcp.editor.badHeader', { v1: line }) };
    }
    const key = line.slice(0, index).trim();
    if (key in headers) {
      return { error: ui('cap.mcp.editor.duplicateHeader', { v1: key }) };
    }
    headers[key] = line.slice(index + 1).trim();
  }
  return { headers };
}

export function McpEditor({
  mode,
  entry,
  seed,
  busy,
  onCancel,
  onSubmit,
}: {
  mode: 'add' | 'edit';
  entry: McpEntry | null;
  /** Values an example fills into an empty add form; editing ignores it. */
  seed?: McpDraftSeed;
  busy: boolean;
  onCancel: () => void;
  onSubmit: (request: McpUpdateRequest) => void;
}) {
  const [draft, setDraft] = useState<Draft>(() => draftFrom(entry, seed));
  const [error, setError] = useState<string | null>(null);
  const update = (patch: Partial<Draft>): void => {
    setDraft((current) => ({ ...current, ...patch }));
  };

  const submit = (): void => {
    const name = draft.name.trim();
    if (name === '') {
      setError(ui('cap.mcp.editor.needName'));
      return;
    }
    const command = lines(draft.args);
    const program = draft.program.trim();
    if (program === '' && command.length > 0) {
      setError(ui('cap.mcp.editor.needProgram'));
      return;
    }
    if (program === '' && draft.url.trim() === '') {
      setError(ui('cap.mcp.needTarget'));
      return;
    }
    const env = envPairs(draft.env);
    if (env.error !== undefined) {
      setError(env.error);
      return;
    }
    const headers = headerPairs(draft.headers);
    if (headers.error !== undefined) {
      setError(headers.error);
      return;
    }
    const timeout = draft.timeoutMs.trim();
    if (timeout !== '' && !/^\d+$/.test(timeout)) {
      setError(ui('cap.mcp.editor.badTimeout'));
      return;
    }
    const allowedTools = lines(draft.allowedTools);
    const deniedTools = lines(draft.deniedTools);
    if (new Set(allowedTools).size !== allowedTools.length
      || new Set(deniedTools).size !== deniedTools.length) {
      setError(ui('cap.mcp.editor.duplicateTool'));
      return;
    }
    const conflict = deniedTools.find((tool) => allowedTools.includes(tool));
    if (conflict !== undefined) {
      setError(ui('cap.mcp.editor.toolConflict', { v1: conflict }));
      return;
    }
    setError(null);
    onSubmit({
      name,
      ...(mode === 'edit' && entry !== null && name !== entry.name
        ? { newName: name }
        : {}),
      ...(draft.transport === '' ? {} : { transport: draft.transport }),
      ...(program === '' ? {} : { command: [program, ...command] }),
      ...(draft.url.trim() === '' ? {} : { url: draft.url.trim() }),
      ...(env.pairs === undefined || env.pairs.length === 0 ? {} : { env: env.pairs }),
      ...(headers.headers === undefined || Object.keys(headers.headers).length === 0
        ? {}
        : { headers: headers.headers }),
      ...(timeout === '' ? {} : { timeoutMs: Number(timeout) }),
      ...(allowedTools.length === 0 ? {} : { allowedTools }),
      ...(deniedTools.length === 0 ? {} : { deniedTools }),
    });
  };

  return (
    <form
      className="settings-admin-editor"
      data-testid="settings-mcp-editor"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <header className="settings-admin-editor-head">
        <div>
          <span className="settings-admin-block-mark" aria-hidden="true">MCP</span>
          <strong>
            {mode === 'add' ? ui('cap.mcp.addTitle') : ui('cap.mcp.editTitle', { v1: entry?.name ?? '' })}
          </strong>
        </div>
        <button
          type="button"
          className="button settings-admin-refresh"
          onClick={onCancel}
          disabled={busy}
        >
          {ui('取消')}
        </button>
      </header>

      {error === null ? null : (
        <p className="banner banner-error" role="alert" data-testid="settings-mcp-editor-error">{error}</p>
      )}

      <div className="settings-admin-editor-grid">
        <label className="settings-admin-field">
          <span>{ui('cap.mcp.name')}</span>
          <input
            className="input"
            value={draft.name}
            placeholder={ui('cap.mcp.name.placeholder')}
            data-testid="settings-mcp-editor-name"
            onChange={(event) => update({ name: event.target.value })}
          />
        </label>
        <label className="settings-admin-field">
          <span>{ui('cap.mcp.editor.transport')}</span>
          <select
            className="input"
            value={draft.transport}
            data-testid="settings-mcp-editor-transport"
            onChange={(event) => update({ transport: event.target.value })}
          >
            <option value="">{ui('cap.mcp.editor.transportAuto')}</option>
            <option value="stdio">stdio</option>
            <option value="http">http</option>
          </select>
        </label>
        <label className="settings-admin-field is-wide">
          <span>{ui('cap.mcp.editor.program')}</span>
          <input
            className="input"
            value={draft.program}
            placeholder="npx"
            data-testid="settings-mcp-editor-program"
            onChange={(event) => update({ program: event.target.value })}
          />
        </label>
        <label className="settings-admin-field is-wide">
          <span>{ui('cap.mcp.editor.args')}</span>
          <textarea
            className="input settings-admin-textarea"
            value={draft.args}
            placeholder={'-y\n@modelcontextprotocol/server-filesystem\nD:\\work'}
            data-testid="settings-mcp-editor-args"
            onChange={(event) => update({ args: event.target.value })}
          />
        </label>
        <label className="settings-admin-field is-wide">
          <span>{ui('cap.mcp.url')}</span>
          <input
            className="input"
            value={draft.url}
            placeholder="https://example.com/mcp"
            data-testid="settings-mcp-editor-url"
            onChange={(event) => update({ url: event.target.value })}
          />
        </label>
        <label className="settings-admin-field">
          <span>{ui('cap.mcp.editor.timeout')}</span>
          <input
            className="input"
            inputMode="numeric"
            value={draft.timeoutMs}
            placeholder={ui('cap.mcp.editor.timeoutPlaceholder')}
            data-testid="settings-mcp-editor-timeout"
            onChange={(event) => update({ timeoutMs: event.target.value })}
          />
        </label>
        <label className="settings-admin-field is-wide">
          <span>{ui('cap.mcp.editor.env')}</span>
          <textarea
            className="input settings-admin-textarea"
            value={draft.env}
            placeholder="API_KEY=..."
            data-testid="settings-mcp-editor-env"
            onChange={(event) => update({ env: event.target.value })}
          />
        </label>
        <label className="settings-admin-field is-wide">
          <span>{ui('cap.mcp.editor.headers')}</span>
          <textarea
            className="input settings-admin-textarea"
            value={draft.headers}
            placeholder="Authorization=Bearer ..."
            data-testid="settings-mcp-editor-headers"
            onChange={(event) => update({ headers: event.target.value })}
          />
        </label>
        <label className="settings-admin-field is-wide">
          <span>{ui('cap.mcp.editor.allowedTools')}</span>
          <textarea
            className="input settings-admin-textarea"
            value={draft.allowedTools}
            placeholder={ui('cap.mcp.editor.allowedToolsPlaceholder')}
            data-testid="settings-mcp-editor-allowed-tools"
            onChange={(event) => update({ allowedTools: event.target.value })}
          />
        </label>
        <label className="settings-admin-field is-wide">
          <span>{ui('cap.mcp.editor.deniedTools')}</span>
          <textarea
            className="input settings-admin-textarea"
            value={draft.deniedTools}
            placeholder={ui('cap.mcp.editor.deniedToolsPlaceholder')}
            data-testid="settings-mcp-editor-denied-tools"
            onChange={(event) => update({ deniedTools: event.target.value })}
          />
        </label>
      </div>

      <p className="settings-admin-hint">{ui('cap.mcp.editor.hint')}</p>
      {mode === 'edit' ? (
        <p className="settings-admin-hint">{ui('cap.mcp.editor.renameHint')}</p>
      ) : null}
      <div className="settings-admin-install-actions">
        <button
          type="submit"
          className="button settings-admin-submit"
          disabled={busy}
          data-testid="settings-mcp-editor-save"
        >
          {busy
            ? ui('写入中…')
            : mode === 'add'
              ? ui('cap.mcp.editor.add')
              : ui('cap.mcp.editor.save')}
        </button>
      </div>
    </form>
  );
}
