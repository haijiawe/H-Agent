// The capabilities section's write controls: skills on disk and MCP entries in
// `config.json`.
//
// Nothing here is a guess about the machine. The lists come from the server,
// which asks the CLI; a failure is printed instead of an empty list, and a
// disabled skill still shows its directory so the operator can find the file.
//
// Two operational rules matter more than the visuals:
// - a mutation is not finished when the POST returns; the list refresh that
//   follows is part of the operation, so `busy` stays set until it lands;
// - deleting an MCP entry is not reversible from the UI, so it needs a second,
//   explicit click before anything is written.
import { useEffect, useMemo, useRef, useState } from 'react';
import { t as ui } from '../../i18n';
import type {
  McpEntry,
  McpImportReply,
  McpImportRequest,
  McpImportScan,
  McpInstallRequest,
  McpLogReport,
  McpOAuthStatus,
  McpProbeReply,
  McpReport,
  McpUpdateRequest,
  MutationReply,
  SkillAdvanced,
  SkillCreateRequest,
  SkillDetail,
  SkillEntry,
  SkillInstallRequest,
  SkillOpenReply,
  SkillRootsUpdateRequest,
  SkillUpdateRequest,
  SkillsReport,
} from '../../api/control/capabilityAdmin';
import { McpEditor } from './McpEditor';
import { McpImportPanel } from './McpImportPanel';
import { DeveloperNav, type DeveloperSection } from './DeveloperNav';
import {
  MCP_EXAMPLES,
  SKILL_EXAMPLES,
  localized,
  type McpDraftSeed,
} from './capabilityExamples';

export interface CapabilityAdminClient {
  skills(): Promise<SkillsReport>;
  skill(name: string): Promise<SkillDetail>;
  setSkillEnabled(name: string, enabled: boolean): Promise<MutationReply>;
  updateSkill(name: string, request: SkillUpdateRequest): Promise<MutationReply>;
  updateSkillRoots(request: SkillRootsUpdateRequest): Promise<SkillsReport>;
  installSkill(request: SkillInstallRequest): Promise<MutationReply>;
  createSkill(request: SkillCreateRequest): Promise<MutationReply>;
  deleteSkill(name: string): Promise<MutationReply>;
  openSkill(name: string, request: { target: 'file' | 'folder' }): Promise<SkillOpenReply>;
  mcpServers(): Promise<McpReport>;
  setMcpEnabled(name: string, enabled: boolean): Promise<MutationReply>;
  updateMcp(name: string, request: McpUpdateRequest): Promise<MutationReply>;
  installMcp(request: McpInstallRequest): Promise<MutationReply>;
  scanMcpImports(): Promise<McpImportScan>;
  importMcp(request: McpImportRequest): Promise<McpImportReply>;
  removeMcp(name: string): Promise<MutationReply>;
  probeMcp(name: string): Promise<McpProbeReply>;
  mcpLog(limit?: number): Promise<McpLogReport>;
  mcpOAuthStatus(name: string): Promise<McpOAuthStatus>;
  startMcpOAuth(name: string): Promise<MutationReply>;
  logoutMcpOAuth(name: string): Promise<McpOAuthStatus>;
}

type SkillDraft = {
  originalName: string;
  name: string;
  description: string;
  body: string;
  path: string;
  root: string;
  enabled: boolean;
  advanced: SkillAdvanced;
  advancedDirty: boolean;
  loading: boolean;
  loaded: boolean;
};

type SkillCreateDraft = {
  name: string;
  description: string;
  body: string;
  root: string;
};

const EMPTY_ADVANCED: SkillAdvanced = {
  argumentHint: '',
  userInvocable: null,
  disableModelInvocation: null,
  context: '',
  paths: [],
  allowedTools: '',
  license: '',
  compatibility: '',
};

/** Lists can be long; render a window and say how much is behind it. */
const PAGE_SIZE = 12;

function messageOf(value: unknown): string {
  return value instanceof Error ? value.message : String(value);
}

function matches(query: string, values: string[]): boolean {
  const needle = query.trim().toLowerCase();
  if (needle === '') return true;
  return values.some((value) => value.toLowerCase().includes(needle));
}

export function CapabilityAdmin({
  client,
  onChanged,
  only,
  onOpenSection,
}: {
  client: CapabilityAdminClient;
  onChanged?: () => void;
  /** A dedicated section renders one block; the overview renders both. */
  only?: 'skills' | 'mcp';
  /** Jump to the other extension panels without closing settings. */
  onOpenSection?: (section: DeveloperSection) => void;
}) {
  const [skills, setSkills] = useState<SkillsReport | null>(null);
  const [mcp, setMcp] = useState<McpReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [skillDir, setSkillDir] = useState('');
  const [skillEditor, setSkillEditor] = useState<SkillDraft | null>(null);
  const [skillError, setSkillError] = useState<string | null>(null);
  const [skillCreator, setSkillCreator] = useState<SkillCreateDraft | null>(null);
  const [skillCreateError, setSkillCreateError] = useState<string | null>(null);
  const [deletingSkill, setDeletingSkill] = useState<string | null>(null);
  const [rootsDraft, setRootsDraft] = useState<string | null>(null);
  const [rootsError, setRootsError] = useState<string | null>(null);
  const [mcpEditor, setMcpEditor] = useState<{
    mode: 'add' | 'edit';
    entry: McpEntry | null;
    seed?: McpDraftSeed;
  } | null>(null);
  const [mcpProbes, setMcpProbes] = useState<Record<string, McpProbeReply | null>>({});
  const [mcpOAuth, setMcpOAuth] = useState<Record<string, McpOAuthStatus | null>>({});
  const [mcpLog, setMcpLog] = useState<McpLogReport | null>(null);
  const [skillQuery, setSkillQuery] = useState('');
  const [mcpQuery, setMcpQuery] = useState('');
  const [skillLimit, setSkillLimit] = useState(PAGE_SIZE);
  const [mcpLimit, setMcpLimit] = useState(PAGE_SIZE);
  const [removingMcp, setRemovingMcp] = useState<string | null>(null);
  const [mcpImportOpen, setMcpImportOpen] = useState(false);
  // A ref closes the gap between the first click and React committing `busy`:
  // two synchronous clicks must not both start a write.
  const busyRef = useRef<string | null>(null);

  const start = (key: string): boolean => {
    if (busyRef.current !== null) return false;
    busyRef.current = key;
    setBusy(key);
    setError(null);
    setNotice(null);
    return true;
  };

  const finish = (): void => {
    busyRef.current = null;
    setBusy(null);
  };

  const readSkills = async (): Promise<void> => {
    setSkills(await client.skills());
  };

  const readMcp = async (): Promise<void> => {
    const report = await client.mcpServers();
    setMcp(report);
    setMcpProbes({});
    setMcpOAuth({});
    setMcpLog(null);
    // OAuth state is a separate query because it lives in the token file, not
    // config.json. Load it for every server with an oauth section so the card
    // does not open on an ambiguous "unknown" until the operator clicks refresh.
    const statuses = await Promise.all(
      report.servers
        .filter((server) => server.oauth)
        .map(async (server) => {
          try {
            return [server.name, await client.mcpOAuthStatus(server.name)] as const;
          } catch (cause: unknown) {
            return [
              server.name,
              {
                name: server.name,
                configured: true,
                authorized: false,
                expiresAt: 0,
                tokenPath: '',
                error: messageOf(cause),
              },
            ] as const;
          }
        }),
    );
    if (statuses.length > 0) setMcpOAuth(Object.fromEntries(statuses));
  };

  const loadSkills = async (): Promise<void> => {
    if (!start('skills')) return;
    try {
      await readSkills();
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const loadMcp = async (): Promise<void> => {
    if (!start('mcp')) return;
    setRemovingMcp(null);
    setMcpProbes({});
    setMcpOAuth({});
    try {
      await readMcp();
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  // A section shell mounts only the active tab. Loading on mount means opening
  // 技能/MCP shows the real list immediately instead of an empty state that
  // looks like the panel has nothing to configure.
  useEffect(() => {
    if (only === 'skills') void loadSkills();
    else if (only === 'mcp') void loadMcp();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [only]);

  const openSkill = (skill: SkillEntry): void => {
    setSkillError(null);
    setSkillEditor({
      originalName: skill.name,
      name: skill.name,
      description: skill.description,
      body: '',
      path: skill.path,
      root: skill.root,
      enabled: skill.enabled,
      advanced: EMPTY_ADVANCED,
      advancedDirty: false,
      loading: true,
      loaded: false,
    });
    void client
      .skill(skill.name)
      .then((detail) => {
        setSkillEditor((current) =>
          current === null || current.originalName !== skill.name
            ? current
            : {
                ...current,
                originalName: detail.name,
                name: detail.name,
                description: detail.description,
                body: detail.body,
                path: detail.path,
                root: detail.root,
                enabled: detail.enabled,
                advanced: detail.advanced,
                advancedDirty: false,
                loading: false,
                loaded: true,
              },
        );
      })
      .catch((cause: unknown) => {
        setSkillError(messageOf(cause));
        setSkillEditor((current) =>
          current === null || current.originalName !== skill.name
            ? current
            : { ...current, loading: false },
        );
      });
  };

  const saveRoots = async (): Promise<void> => {
    if (rootsDraft === null) return;
    const lines = rootsDraft
      .split('\n')
      .map((line) => line.trim())
      .filter((line) => line !== '');
    const bad = lines.find(
      (line) =>
        !(
          line === '~' ||
          line.startsWith('~/') ||
          line.startsWith('~\\') ||
          line.startsWith('/') ||
          line.startsWith('\\\\') ||
          /^[A-Za-z]:[\\/]/.test(line)
        ),
    );
    if (bad !== undefined) {
      setRootsError(ui('cap.skills.roots.absolute', { v1: bad }));
      return;
    }
    const seen = new Set<string>();
    const duplicate = lines.find((line) => {
      const key = line.replace(/\\/g, '/').toLowerCase();
      if (seen.has(key)) return true;
      seen.add(key);
      return false;
    });
    if (duplicate !== undefined) {
      setRootsError(ui('cap.skills.roots.duplicate', { v1: duplicate }));
      return;
    }
    if (!start('skill-roots')) return;
    setRootsError(null);
    try {
      const report = await client.updateSkillRoots({ roots: lines });
      setSkills(report);
      setRootsDraft(null);
      setNotice(ui('cap.skills.roots.saved'));
      onChanged?.();
    } catch (cause: unknown) {
      setRootsError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const perform = async (
    key: string,
    action: () => Promise<MutationReply>,
    after: () => Promise<void> | void,
    fallback?: string,
  ): Promise<void> => {
    if (!start(key)) return;
    try {
      const reply = await action();
      setNotice(
        reply.message ||
          fallback ||
          `${reply.name}: ${reply.enabled ? ui('已启用') : ui('已停用')}`,
      );
      // Refresh before releasing the buttons. The list is the confirmation the
      // operator reads; a stale row under an enabled button would be a lie.
      await after();
      onChanged?.();
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const openSkillLocation = async (
    name: string,
    target: 'file' | 'folder',
  ): Promise<void> => {
    if (!start(`skill-open:${name}:${target}`)) return;
    try {
      const reply = await client.openSkill(name, { target });
      setNotice(reply.message || ui('cap.skills.opened', { v1: name }));
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const probeMcp = async (name: string): Promise<void> => {
    if (!start(`mcp-probe:${name}`)) return;
    try {
      const reply = await client.probeMcp(name);
      setMcpProbes((current) => ({ ...current, [name]: reply }));
      setNotice(
        reply.ok
          ? ui('cap.mcp.probe.ok', { v1: name, v2: String(reply.tools.length) })
          : ui('cap.mcp.probe.failed', { v1: name }),
      );
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const readMcpLog = async (): Promise<void> => {
    if (!start('mcp-log')) return;
    try {
      setMcpLog(await client.mcpLog(20));
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const readMcpOAuth = async (name: string): Promise<void> => {
    if (!start(`mcp-oauth:${name}`)) return;
    try {
      const status = await client.mcpOAuthStatus(name);
      setMcpOAuth((current) => ({ ...current, [name]: status }));
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const startMcpOAuth = async (name: string): Promise<void> => {
    if (!start(`mcp-oauth-login:${name}`)) return;
    try {
      const reply = await client.startMcpOAuth(name);
      setNotice(reply.message || ui('cap.mcp.oauth.started'));
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const logoutMcpOAuth = async (name: string): Promise<void> => {
    if (!start(`mcp-oauth-logout:${name}`)) return;
    try {
      const status = await client.logoutMcpOAuth(name);
      setMcpOAuth((current) => ({ ...current, [name]: status }));
      setNotice(ui('cap.mcp.oauth.loggedOut', { v1: name }));
    } catch (cause: unknown) {
      setError(messageOf(cause));
    } finally {
      finish();
    }
  };

  const updateAdvanced = (patch: Partial<SkillAdvanced>): void => {
    setSkillEditor((current) =>
      current === null
        ? current
        : {
            ...current,
            advanced: { ...current.advanced, ...patch },
            advancedDirty: true,
          },
    );
  };

  const submitSkillCreate = async (): Promise<void> => {
    if (skillCreator === null || !start('skill-create')) return;
    const name = skillCreator.name.trim();
    const description = skillCreator.description.replace(/\s+/g, ' ').trim();
    if (!/^[a-z0-9][a-z0-9-]{0,63}$/.test(name)) {
      setSkillCreateError(ui('cap.skills.editor.badName'));
      finish();
      return;
    }
    if (description === '') {
      setSkillCreateError(ui('cap.skills.editor.needDescription'));
      finish();
      return;
    }
    setSkillCreateError(null);
    try {
      await client.createSkill({
        name,
        description,
        body: skillCreator.body,
        ...(skillCreator.root === '' ? {} : { root: skillCreator.root }),
      });
      setSkillCreator(null);
      await readSkills();
      setNotice(ui('cap.skills.created', { v1: name }));
      onChanged?.();
    } catch (cause: unknown) {
      setSkillCreateError(messageOf(cause));
    } finally {
      finish();
    }
  };  const startSkillExample = (exampleId: string): void => {
    const example = SKILL_EXAMPLES.find((item) => item.id === exampleId);
    if (example === undefined) return;
    setSkillCreator({
      name: example.name,
      description: localized(example.description),
      body: localized(example.body),
      root: skills?.roots[0] ?? '',
    });
    setSkillCreateError(null);
  };

  const startMcpExample = (exampleId: string): void => {
    const example = MCP_EXAMPLES.find((item) => item.id === exampleId);
    if (example === undefined) return;
    setMcpEditor({ mode: 'add', entry: null, seed: example.seed });
  };


  const skillRows = useMemo(
    () =>
      (skills?.skills ?? []).filter((skill) =>
        matches(skillQuery, [skill.name, skill.description, skill.path]),
      ),
    [skills, skillQuery],
  );
  const shownSkills = skillRows.slice(0, skillLimit);
  const skillRest = skillRows.length - shownSkills.length;

  const mcpRows = useMemo(
    () =>
      (mcp?.servers ?? []).filter((server) =>
        matches(mcpQuery, [
          server.name,
          server.transport,
          server.command.join(' '),
          server.url,
          server.problem,
        ]),
      ),
    [mcp, mcpQuery],
  );
  const shownMcp = mcpRows.slice(0, mcpLimit);
  const mcpRest = mcpRows.length - shownMcp.length;

  const skillCount = skills?.skills.length ?? 0;
  const enabledSkills = skills?.skills.filter((skill) => skill.enabled).length ?? 0;
  const skillRoots =
    skills === null || skills.roots.length === 0
      ? ui('cap.skills.roots.none')
      : skills.roots.join(' · ');
  const mcpCount = mcp?.servers.length ?? 0;
  const enabledMcp = mcp?.servers.filter((server) => server.enabled).length ?? 0;

  return (
    <section
      className="settings-capability-admin"
      aria-label={
        only === 'skills'
          ? ui('cap.skills.title')
          : only === 'mcp'
            ? ui('cap.servers')
            : ui('cap.admin.title')
      }
      aria-busy={busy !== null}
    >
      {only === undefined ? (
        <header className="settings-admin-head">
          <div>
            <h3>{ui('cap.admin.title')}</h3>
            <p>{ui('cap.admin.lead')}</p>
          </div>
        </header>
      ) : null}

      {error === null ? null : (
        <p className="banner banner-error" role="alert">{error}</p>
      )}
      {notice === null ? null : <p className="settings-note" role="status">{notice}</p>}

      {only === undefined ? null : <DeveloperNav active={only} onOpen={onOpenSection} />}

      {only === 'mcp' ? null : (
      <details
        className="settings-capability-block"
        data-testid="settings-skills-block"
        open={only === 'skills'}
      >
        <summary>
          <span className="settings-admin-block-mark" aria-hidden="true">SK</span>
          <span className="settings-admin-block-heading">
            <span className="settings-admin-block-title">{ui('cap.skills.title')}</span>
            <span className="settings-admin-block-caption">{ui('cap.skills.caption')}</span>
          </span>
          <span className={skills === null ? 'settings-admin-block-state' : 'settings-admin-block-state is-loaded'}>
            {skills === null
              ? ui('cap.admin.notLoaded')
              : ui('cap.admin.counts', { v1: skillCount, v2: enabledSkills })}
          </span>
        </summary>

        <div className="settings-admin-panel">
          <p className="settings-admin-hint">{ui('cap.skills.panelHint')}</p>

          {skills === null ? (
            <div className="settings-admin-empty-state">
              <span className="settings-admin-empty-mark" aria-hidden="true">SK</span>
              <div className="settings-admin-empty-copy">
                <strong>{ui('cap.skills.emptyState')}</strong>
                <p>{ui('cap.skills.emptyStateHint')}</p>
              </div>
              <button
                type="button"
                className="button settings-admin-primary"
                onClick={() => void loadSkills()}
                disabled={busy !== null}
              >
                {busy === 'skills' ? ui('cap.loading') : ui('cap.skills.load')}
              </button>
            </div>
          ) : (
            <>
              <div className="settings-admin-toolbar">
                <div className="settings-admin-stats" data-testid="settings-skills-summary">
                  <span className="settings-admin-stat">
                    <strong>{skillCount}</strong>
                    <small>{ui('cap.skills.count')}</small>
                  </span>
                  <span className="settings-admin-stat">
                    <strong>{enabledSkills}</strong>
                    <small>{ui('已启用')}</small>
                  </span>
                </div>
                <div className="settings-admin-root">
                  <span>{ui('cap.skills.root')}</span>
                  <code title={skillRoots}>{skillRoots}</code>
                </div>
                <button
                  type="button"
                  className="button settings-admin-refresh"
                  onClick={() => void loadSkills()}
                  disabled={busy !== null}
                >
                  {busy === 'skills' ? ui('cap.loading') : ui('cap.skills.refresh')}
                </button>
                <button
                  type="button"
                  className="button settings-admin-refresh"
                  data-testid="settings-skills-roots-edit"
                  onClick={() => {
                    setRootsDraft(skills.roots.join('\n'));
                    setRootsError(null);
                  }}
                  disabled={busy !== null || rootsDraft !== null}
                >
                  {ui('cap.skills.roots.edit')}
                </button>
                <button
                  type="button"
                  className="button settings-admin-primary"
                  data-testid="settings-skill-create"
                  onClick={() => {
                    setSkillCreator({
                      name: '',
                      description: '',
                      body: '',
                      root: skills.roots[0] ?? '',
                    });
                    setSkillCreateError(null);
                  }}
                  disabled={busy !== null || skillCreator !== null}
                >
                  {ui('cap.skills.create')}
                </button>
              </div>

              {skillCreator !== null ? null : (
                <div className="settings-capability-examples" data-testid="settings-skill-examples">
                  <div className="settings-capability-examples-copy">
                    <strong>{ui('cap.skills.examples.title')}</strong>
                    <p>{ui('cap.skills.examples.hint')}</p>
                  </div>
                  <div className="settings-capability-example-list">
                    {SKILL_EXAMPLES.map((example) => (
                      <button
                        key={example.id}
                        type="button"
                        className={
                          example.id === 'session-retro'
                            ? 'settings-capability-example is-evolution'
                            : 'settings-capability-example'
                        }
                        data-testid={`settings-skill-example-${example.id}`}
                        title={localized(example.description)}
                        disabled={busy !== null}
                        onClick={() => startSkillExample(example.id)}
                      >
                        <span className="settings-capability-example-mark" aria-hidden="true">+</span>
                        {localized(example.label)}
                      </button>
                    ))}
                  </div>
                </div>
              )}

              {skills.warnings.length === 0 && skills.skipped.length === 0 ? null : (
                <details className="settings-admin-diagnostics" data-testid="settings-skills-diagnostics">
                  <summary>
                    {ui('cap.skills.diagnostics', {
                      v1: skills.warnings.length + skills.skipped.length,
                    })}
                  </summary>
                  {skills.skipped.length === 0 ? null : (
                    <div>
                      <strong>{ui('cap.skills.skipped')}</strong>
                      <ul>
                        {skills.skipped.map((line) => (
                          <li key={line}><code>{line}</code></li>
                        ))}
                      </ul>
                    </div>
                  )}
                  {skills.warnings.length === 0 ? null : (
                    <div>
                      <strong>{ui('cap.skills.warnings')}</strong>
                      <ul>
                        {skills.warnings.map((line) => (
                          <li key={line}><code>{line}</code></li>
                        ))}
                      </ul>
                    </div>
                  )}
                </details>
              )}

              {skillCreator === null ? null : (
                <form
                  className="settings-admin-editor"
                  data-testid="settings-skill-create-form"
                  onSubmit={(event) => {
                    event.preventDefault();
                    void submitSkillCreate();
                  }}
                >
                  <header className="settings-admin-editor-head">
                    <div>
                      <strong>{ui('cap.skills.createTitle')}</strong>
                      <p>{ui('cap.skills.createHint')}</p>
                    </div>
                    <button
                      type="button"
                      className="button settings-admin-refresh"
                      disabled={busy !== null}
                      onClick={() => {
                        setSkillCreator(null);
                        setSkillCreateError(null);
                      }}
                    >
                      {ui('取消')}
                    </button>
                  </header>
                  {skillCreateError === null ? null : (
                    <p className="banner banner-error" role="alert">{skillCreateError}</p>
                  )}
                  <div className="settings-admin-editor-grid">
                    <label className="settings-admin-field">
                      <span>{ui('cap.skills.editor.name')}</span>
                      <input
                        className="input"
                        value={skillCreator.name}
                        data-testid="settings-skill-create-name"
                        onChange={(event) => {
                          setSkillCreateError(null);
                          setSkillCreator((current) =>
                            current === null ? current : { ...current, name: event.target.value },
                          );
                        }}
                      />
                    </label>
                    <label className="settings-admin-field">
                      <span>{ui('cap.skills.createRoot')}</span>
                      <select
                        className="input"
                        value={skillCreator.root}
                        data-testid="settings-skill-create-root"
                        onChange={(event) =>
                          setSkillCreator((current) =>
                            current === null ? current : { ...current, root: event.target.value },
                          )
                        }
                      >
                        {skills.roots.map((root) => (
                          <option key={root} value={root}>{root}</option>
                        ))}
                      </select>
                    </label>
                    <label className="settings-admin-field is-wide">
                      <span>{ui('cap.skills.editor.description')}</span>
                      <textarea
                        className="input settings-admin-textarea"
                        value={skillCreator.description}
                        data-testid="settings-skill-create-description"
                        onChange={(event) => {
                          setSkillCreateError(null);
                          setSkillCreator((current) =>
                            current === null
                              ? current
                              : { ...current, description: event.target.value },
                          );
                        }}
                      />
                    </label>
                    <label className="settings-admin-field is-wide">
                      <span>{ui('cap.skills.editor.body')}</span>
                      <textarea
                        className="input settings-admin-textarea is-body"
                        value={skillCreator.body}
                        data-testid="settings-skill-create-body"
                        placeholder={ui('cap.skills.createBodyPlaceholder')}
                        onChange={(event) =>
                          setSkillCreator((current) =>
                            current === null ? current : { ...current, body: event.target.value },
                          )
                        }
                      />
                    </label>
                  </div>
                  <div className="settings-admin-install-actions">
                    <button
                      type="submit"
                      className="button settings-admin-submit"
                      data-testid="settings-skill-create-submit"
                      disabled={busy !== null}
                    >
                      {busy === 'skill-create' ? ui('写入中…') : ui('cap.skills.createSubmit')}
                    </button>
                  </div>
                </form>
              )}

              {rootsDraft === null ? null : (
                <form
                  className="settings-admin-editor"
                  data-testid="settings-skills-roots-editor"
                  onSubmit={(event) => {
                    event.preventDefault();
                    void saveRoots();
                  }}
                >
                  <header className="settings-admin-editor-head">
                    <div>
                      <strong>{ui('cap.skills.roots.title')}</strong>
                      <p>{ui('cap.skills.roots.hint')}</p>
                    </div>
                    <div className="settings-admin-install-actions">
                      <button
                        type="button"
                        className="button settings-admin-refresh"
                        disabled={busy !== null}
                        onClick={() => {
                          setRootsDraft(null);
                          setRootsError(null);
                        }}
                      >
                        {ui('取消')}
                      </button>
                      <button
                        type="submit"
                        className="button settings-admin-submit"
                        data-testid="settings-skills-roots-save"
                        disabled={busy !== null}
                      >
                        {busy === 'skill-roots' ? ui('写入中…') : ui('保存')}
                      </button>
                    </div>
                  </header>
                  {rootsError === null ? null : (
                    <p className="banner banner-error" role="alert">{rootsError}</p>
                  )}
                  <label className="settings-admin-field is-wide">
                    <span>{ui('cap.skills.roots.field')}</span>
                    <textarea
                      className="input settings-admin-textarea is-body"
                      value={rootsDraft}
                      data-testid="settings-skills-roots-input"
                      placeholder={ui('cap.skills.roots.placeholder')}
                      onChange={(event) => {
                        setRootsDraft(event.target.value);
                        setRootsError(null);
                      }}
                    />
                  </label>
                  <p className="settings-admin-hint">{ui('cap.skills.roots.default')}</p>
                </form>
              )}

              {skills.skills.length === 0 ? (
                <p className="settings-admin-empty">{ui('cap.skills.empty')}</p>
              ) : (
                <>
                  <div className="settings-admin-listbar">
                    <label className="settings-admin-search">
                      <span aria-hidden="true">⌕</span>
                      <input
                        type="search"
                        value={skillQuery}
                        placeholder={ui('cap.admin.searchSkills')}
                        aria-label={ui('cap.admin.searchSkills')}
                        data-testid="settings-skills-search"
                        onChange={(event) => {
                          setSkillQuery(event.target.value);
                          setSkillLimit(PAGE_SIZE);
                        }}
                      />
                    </label>
                    <span className="settings-admin-limit" data-testid="settings-skills-limit">
                      {ui('cap.admin.showing', {
                        v1: shownSkills.length,
                        v2: skillRows.length,
                      })}
                    </span>
                  </div>

                  {skillRows.length === 0 ? (
                    <div className="settings-admin-empty" data-testid="settings-skills-nomatch">
                      <span>{ui('cap.admin.noMatch')}</span>
                      <button
                        type="button"
                        className="button settings-admin-refresh"
                        onClick={() => {
                          setSkillQuery('');
                          setSkillLimit(PAGE_SIZE);
                        }}
                      >
                        {ui('cap.admin.clearSearch')}
                      </button>
                    </div>
                  ) : (
                    <ul className="settings-admin-list">
                      {shownSkills.map((skill) => (
                        <li
                          key={`${skill.root}/${skill.name}`}
                          className={
                            skill.enabled
                              ? 'settings-admin-card is-enabled'
                              : 'settings-admin-card is-disabled'
                          }
                        >
                          <span className="settings-admin-state-dot" aria-hidden="true" />
                          <div className="settings-admin-card-body">
                            <div className="settings-admin-card-head">
                              <strong className="settings-admin-name">{skill.name}</strong>
                              <span className={skill.enabled ? 'settings-badge settings-badge-accent' : 'settings-badge'}>
                                {skill.enabled ? ui('已启用') : ui('已停用')}
                              </span>
                            </div>
                            <p className="settings-admin-card-desc">
                              {skill.description || ui('cap.admin.noDescription')}
                            </p>
                            <code className="settings-admin-card-path" title={skill.path}>{skill.path}</code>
                          </div>
                          <div className="settings-admin-actions">
                            <button
                              type="button"
                              className="button settings-admin-card-action"
                              data-testid={`settings-skill-edit-${skill.name}`}
                              disabled={busy !== null}
                              onClick={() => openSkill(skill)}
                            >
                              {ui('编辑')}
                            </button>
                            <button
                              type="button"
                              className="button settings-admin-card-action"
                              data-testid={`settings-skill-open-file-${skill.name}`}
                              disabled={busy !== null}
                              onClick={() => void openSkillLocation(skill.name, 'file')}
                            >
                              {ui('cap.skills.openFile')}
                            </button>
                            <button
                              type="button"
                              className="button settings-admin-card-action"
                              data-testid={`settings-skill-open-folder-${skill.name}`}
                              disabled={busy !== null}
                              onClick={() => void openSkillLocation(skill.name, 'folder')}
                            >
                              {ui('cap.skills.openFolder')}
                            </button>
                            <button
                              type="button"
                              className={
                                skill.enabled
                                  ? 'button settings-admin-card-action'
                                  : 'button settings-admin-card-action is-enable'
                              }
                              data-testid={`settings-skill-toggle-${skill.name}`}
                              disabled={busy !== null}
                              onClick={() =>
                                void perform(
                                  `skill:${skill.name}`,
                                  () => client.setSkillEnabled(skill.name, !skill.enabled),
                                  readSkills,
                                )
                              }
                            >
                              {busy === `skill:${skill.name}`
                                ? ui('cap.admin.working')
                                : skill.enabled
                                  ? ui('停用')
                                  : ui('启用')}
                            </button>
                            {deletingSkill === skill.name ? (
                              <div
                                className="settings-admin-confirm"
                                role="group"
                                aria-label={ui('cap.skills.deleteConfirm', { v1: skill.name })}
                                data-testid={`settings-skill-confirm-${skill.name}`}
                              >
                                <span>{ui('cap.skills.deleteConfirm', { v1: skill.name })}</span>
                                <button
                                  type="button"
                                  className="button settings-admin-card-action settings-admin-action-danger"
                                  data-testid={`settings-skill-delete-${skill.name}`}
                                  disabled={busy !== null}
                                  onClick={() => {
                                    setDeletingSkill(null);
                                    void perform(
                                      `skill-delete:${skill.name}`,
                                      () => client.deleteSkill(skill.name),
                                      readSkills,
                                      ui('cap.skills.deleted', { v1: skill.name }),
                                    );
                                  }}
                                >
                                  {ui('cap.admin.confirmRemove')}
                                </button>
                                <button
                                  type="button"
                                  className="button settings-admin-card-action"
                                  disabled={busy !== null}
                                  onClick={() => setDeletingSkill(null)}
                                >
                                  {ui('取消')}
                                </button>
                              </div>
                            ) : (
                              <button
                                type="button"
                                className="button settings-admin-card-action settings-admin-action-danger"
                                data-testid={`settings-skill-delete-open-${skill.name}`}
                                disabled={busy !== null}
                                onClick={() => setDeletingSkill(skill.name)}
                              >
                                {ui('删除')}
                              </button>
                            )}
                          </div>
                        </li>
                      ))}
                    </ul>
                  )}

                  {skillRest > 0 ? (
                    <button
                      type="button"
                      className="button settings-admin-more"
                      data-testid="settings-skills-more"
                      onClick={() => setSkillLimit((limit) => limit + PAGE_SIZE)}
                    >
                      {ui('cap.admin.more', { v1: skillRest })}
                    </button>
                  ) : null}
                </>
              )}

              <form
                className="settings-admin-install"
                onSubmit={(event) => {
                  event.preventDefault();
                  const from = skillDir.trim();
                  if (from === '' || busy !== null) return;
                  void perform(
                    'skill-install',
                    () => client.installSkill({ from }),
                    async () => {
                      setSkillDir('');
                      await readSkills();
                    },
                  );
                }}
              >
                <div className="settings-admin-install-head">
                  <strong>{ui('cap.skills.install')}</strong>
                  <p>{ui('cap.skills.installHint')}</p>
                </div>
                <div className="settings-admin-install-row">
                  <label className="settings-admin-field">
                    <span>{ui('cap.skills.dir')}</span>
                    <input
                      className="input"
                      value={skillDir}
                      placeholder={ui('cap.skills.dir.placeholder')}
                      onChange={(event) => setSkillDir(event.target.value)}
                    />
                  </label>
                  <button
                    type="submit"
                    className="button settings-admin-submit"
                    disabled={busy !== null || skillDir.trim() === ''}
                  >
                    {busy === 'skill-install' ? ui('cap.skills.installing') : ui('安装')}
                  </button>
                </div>
              </form>

              {skillEditor === null ? null : (
                <form
                  className="settings-admin-editor"
                  data-testid="settings-skill-editor"
                  onSubmit={(event) => {
                    event.preventDefault();
                    if (!skillEditor.loaded) {
                      setSkillError(ui('cap.skills.editor.loadFirst'));
                      return;
                    }
                    const description = skillEditor.description.replace(/\s+/g, ' ').trim();
                    if (description === '') {
                      setSkillError(ui('cap.skills.editor.needDescription'));
                      return;
                    }
                    const nextName = skillEditor.name.trim();
                    if (nextName === '') {
                      setSkillError(ui('cap.skills.editor.needName'));
                      return;
                    }
                    if (
                      nextName !== skillEditor.originalName &&
                      !/^[a-z0-9][a-z0-9-]{0,63}$/.test(nextName)
                    ) {
                      setSkillError(ui('cap.skills.editor.badName'));
                      return;
                    }
                    const request: SkillUpdateRequest = {
                      description,
                      body: skillEditor.body,
                      ...(skillEditor.advancedDirty ? { advanced: skillEditor.advanced } : {}),
                    };
                    if (nextName !== skillEditor.originalName) request.newName = nextName;
                    void perform(
                      `skill-update:${skillEditor.originalName}`,
                      () => client.updateSkill(skillEditor.originalName, request),
                      async () => {
                        setSkillEditor(null);
                        await readSkills();
                      },
                      ui('cap.skills.editor.saved', { v1: nextName }),
                    );
                  }}
                >
                  <header className="settings-admin-editor-head">
                    <div>
                      <span className="settings-admin-block-mark" aria-hidden="true">SK</span>
                      <strong>
                        {ui('cap.skills.editor.title', { v1: skillEditor.originalName })}
                      </strong>
                      <p>{skillEditor.path}</p>
                    </div>
                    <button
                      type="button"
                      className="button settings-admin-refresh"
                      disabled={busy !== null}
                      onClick={() => {
                        setSkillEditor(null);
                        setSkillError(null);
                      }}
                    >
                      {ui('取消')}
                    </button>
                  </header>
                  {skillEditor.loading ? (
                    <p className="settings-admin-hint" role="status">
                      {ui('cap.skills.editor.loading')}
                    </p>
                  ) : null}
                  {skillError === null ? null : (
                    <p className="banner banner-error" role="alert">{skillError}</p>
                  )}
                  <div className="settings-admin-editor-grid">
                    <label className="settings-admin-field">
                      <span>{ui('cap.skills.editor.name')}</span>
                      <input
                        className="input"
                        value={skillEditor.name}
                        data-testid="settings-skill-editor-name"
                        disabled={!skillEditor.loaded || busy !== null}
                        onChange={(event) => {
                          setSkillError(null);
                          setSkillEditor((current) =>
                            current === null ? current : { ...current, name: event.target.value },
                          );
                        }}
                      />
                    </label>
                    <label className="settings-admin-field">
                      <span>{ui('cap.skills.editor.status')}</span>
                      <input
                        className="input"
                        value={skillEditor.enabled ? ui('已启用') : ui('已停用')}
                        readOnly
                      />
                    </label>
                    <label className="settings-admin-field is-wide">
                      <span>{ui('cap.skills.editor.description')}</span>
                      <textarea
                        className="input settings-admin-textarea"
                        value={skillEditor.description}
                        data-testid="settings-skill-editor-description"
                        disabled={!skillEditor.loaded || busy !== null}
                        onChange={(event) => {
                          setSkillError(null);
                          setSkillEditor((current) =>
                            current === null ? current : { ...current, description: event.target.value },
                          );
                        }}
                      />
                    </label>
                    <label className="settings-admin-field is-wide">
                      <span>{ui('cap.skills.editor.body')}</span>
                      <textarea
                        className="input settings-admin-textarea is-body"
                        value={skillEditor.body}
                        data-testid="settings-skill-editor-body"
                        disabled={!skillEditor.loaded || busy !== null}
                        onChange={(event) => {
                          setSkillError(null);
                          setSkillEditor((current) =>
                            current === null ? current : { ...current, body: event.target.value },
                          );
                        }}
                      />
                    </label>
                  </div>
                  <details className="settings-admin-advanced">
                    <summary>{ui('cap.skills.advanced.title')}</summary>
                    <p className="settings-admin-hint">{ui('cap.skills.advanced.hint')}</p>
                    <div className="settings-admin-editor-grid">
                      <label className="settings-admin-field">
                        <span>{ui('cap.skills.advanced.argumentHint')}</span>
                        <input
                          className="input"
                          value={skillEditor.advanced.argumentHint}
                          data-testid="settings-skill-editor-argument-hint"
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) => updateAdvanced({ argumentHint: event.target.value })}
                        />
                      </label>
                      <label className="settings-admin-field">
                        <span>{ui('cap.skills.advanced.context')}</span>
                        <select
                          className="input"
                          value={skillEditor.advanced.context}
                          data-testid="settings-skill-editor-context"
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) => updateAdvanced({ context: event.target.value })}
                        >
                          <option value="">{ui('cap.skills.advanced.unset')}</option>
                          <option value="inline">inline</option>
                          <option value="fork">fork</option>
                        </select>
                      </label>
                      <label className="settings-admin-field">
                        <span>{ui('cap.skills.advanced.userInvocable')}</span>
                        <select
                          className="input"
                          value={
                            skillEditor.advanced.userInvocable === null
                              ? ''
                              : String(skillEditor.advanced.userInvocable)
                          }
                          data-testid="settings-skill-editor-user-invocable"
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) =>
                            updateAdvanced({
                              userInvocable:
                                event.target.value === ''
                                  ? null
                                  : event.target.value === 'true',
                            })
                          }
                        >
                          <option value="">{ui('cap.skills.advanced.unset')}</option>
                          <option value="true">true</option>
                          <option value="false">false</option>
                        </select>
                      </label>
                      <label className="settings-admin-field">
                        <span>{ui('cap.skills.advanced.disableModel')}</span>
                        <select
                          className="input"
                          value={
                            skillEditor.advanced.disableModelInvocation === null
                              ? ''
                              : String(skillEditor.advanced.disableModelInvocation)
                          }
                          data-testid="settings-skill-editor-disable-model"
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) =>
                            updateAdvanced({
                              disableModelInvocation:
                                event.target.value === ''
                                  ? null
                                  : event.target.value === 'true',
                            })
                          }
                        >
                          <option value="">{ui('cap.skills.advanced.unset')}</option>
                          <option value="true">true</option>
                          <option value="false">false</option>
                        </select>
                      </label>
                      <label className="settings-admin-field is-wide">
                        <span>{ui('cap.skills.advanced.paths')}</span>
                        <textarea
                          className="input settings-admin-textarea"
                          value={skillEditor.advanced.paths.join('\n')}
                          data-testid="settings-skill-editor-paths"
                          placeholder="src/**/*.ts"
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) =>
                            updateAdvanced({
                              paths: event.target.value
                                .split('\n')
                                .map((line) => line.trim())
                                .filter((line) => line !== ''),
                            })
                          }
                        />
                      </label>
                      <label className="settings-admin-field is-wide">
                        <span>{ui('cap.skills.advanced.allowedTools')}</span>
                        <input
                          className="input"
                          value={skillEditor.advanced.allowedTools}
                          data-testid="settings-skill-editor-allowed-tools"
                          placeholder="Read, Grep, Bash(git:*)"
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) => updateAdvanced({ allowedTools: event.target.value })}
                        />
                      </label>
                      <label className="settings-admin-field">
                        <span>{ui('cap.skills.advanced.license')}</span>
                        <input
                          className="input"
                          value={skillEditor.advanced.license}
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) => updateAdvanced({ license: event.target.value })}
                        />
                      </label>
                      <label className="settings-admin-field">
                        <span>{ui('cap.skills.advanced.compatibility')}</span>
                        <input
                          className="input"
                          value={skillEditor.advanced.compatibility}
                          disabled={!skillEditor.loaded || busy !== null}
                          onChange={(event) => updateAdvanced({ compatibility: event.target.value })}
                        />
                      </label>
                    </div>
                  </details>
                  <p className="settings-admin-hint">{ui('cap.skills.editor.hint')}</p>
                  <p className="settings-admin-hint">{ui('cap.skills.editor.renameHint')}</p>
                  <div className="settings-admin-install-actions">
                    <button
                      type="submit"
                      className="button settings-admin-submit"
                      data-testid="settings-skill-editor-save"
                      disabled={
                        busy !== null ||
                        !skillEditor.loaded ||
                        skillEditor.loading ||
                        skillEditor.description.trim() === ''
                      }
                    >
                      {busy === `skill-update:${skillEditor.originalName}`
                        ? ui('写入中…')
                        : ui('保存')}
                    </button>
                  </div>
                </form>
              )}
            </>
          )}
        </div>
      </details>
      )}

      {only === 'skills' ? null : (
      <details
        className="settings-capability-block"
        data-testid="settings-mcp-block"
        open={only === 'mcp'}
      >
        <summary>
          <span className="settings-admin-block-mark" aria-hidden="true">MCP</span>
          <span className="settings-admin-block-heading">
            <span className="settings-admin-block-title">{ui('cap.mcp.title')}</span>
            <span className="settings-admin-block-caption">{ui('cap.mcp.caption')}</span>
          </span>
          <span className={mcp === null ? 'settings-admin-block-state' : 'settings-admin-block-state is-loaded'}>
            {mcp === null
              ? ui('cap.admin.notLoaded')
              : ui('cap.admin.counts', { v1: mcpCount, v2: enabledMcp })}
          </span>
        </summary>

        <div className="settings-admin-panel">
          <p className="settings-admin-hint">{ui('cap.mcp.panelHint')}</p>

          {mcp === null ? (
            <div className="settings-admin-empty-state">
              <span className="settings-admin-empty-mark" aria-hidden="true">MCP</span>
              <div className="settings-admin-empty-copy">
                <strong>{ui('cap.mcp.emptyState')}</strong>
                <p>{ui('cap.mcp.emptyStateHint')}</p>
              </div>
              <button
                type="button"
                className="button settings-admin-primary"
                onClick={() => void loadMcp()}
                disabled={busy !== null}
              >
                {busy === 'mcp' ? ui('cap.loading') : ui('cap.mcp.load')}
              </button>
            </div>
          ) : (
            <>
              <div className="settings-admin-toolbar">
                <div className="settings-admin-stats" data-testid="settings-mcp-summary">
                  <span className="settings-admin-stat">
                    <strong>{mcpCount}</strong>
                    <small>{ui('cap.mcp.serverCount')}</small>
                  </span>
                  <span className="settings-admin-stat">
                    <strong>{enabledMcp}</strong>
                    <small>{ui('已启用')}</small>
                  </span>
                </div>
                <div className="settings-admin-root">
                  <span>{ui('cap.mcp.file')}</span>
                  <code>config.json</code>
                </div>
                <button
                  type="button"
                  className="button settings-admin-refresh"
                  data-testid="settings-mcp-import-open"
                  disabled={busy !== null}
                  onClick={() => setMcpImportOpen((open) => !open)}
                >
                  {mcpImportOpen ? ui('cap.mcp.import.close') : ui('cap.mcp.import.open')}
                </button>
                <button
                  type="button"
                  className="button settings-admin-refresh"
                  data-testid="settings-mcp-log-refresh"
                  onClick={() => void readMcpLog()}
                  disabled={busy !== null}
                >
                  {busy === 'mcp-log' ? ui('cap.loading') : ui('cap.mcp.log.refresh')}
                </button>
                <button
                  type="button"
                  className="button settings-admin-refresh"
                  onClick={() => void loadMcp()}
                  disabled={busy !== null}
                >
                  {busy === 'mcp' ? ui('cap.loading') : ui('cap.mcp.refresh')}
                </button>
              </div>

              {mcpLog === null ? null : (
                <div className="settings-admin-mcp-log" data-testid="settings-mcp-log">
                  <strong>{ui('cap.mcp.log.title', { v1: String(mcpLog.entries.length) })}</strong>
                  {mcpLog.entries.length === 0 ? (
                    <p>{ui('cap.mcp.log.empty')}</p>
                  ) : (
                    <ul>
                      {mcpLog.entries.map((entry, index) => (
                        <li key={`${entry.at}-${entry.server}-${index}`} className={entry.ok ? 'is-ok' : 'is-error'}>
                          <code>{entry.at}</code>
                          <span>{entry.server}</span>
                          <span>{entry.status}</span>
                          <small>
                            {ui('cap.mcp.log.meta', {
                              v1: entry.source,
                              v2: String(entry.toolCount),
                              v3: String(entry.hiddenTools),
                            })}
                          </small>
                          {entry.error ? <em>{entry.error}</em> : null}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              )}

              {mcpImportOpen ? (
                <McpImportPanel
                  client={client}
                  onClose={() => setMcpImportOpen(false)}
                  onImported={async () => {
                    await readMcp();
                    onChanged?.();
                  }}
                />
              ) : null}

              {mcp.servers.length === 0 ? (
                <p className="settings-admin-empty">{ui('cap.mcp.empty')}</p>
              ) : (
                <>
                  <div className="settings-admin-listbar">
                    <label className="settings-admin-search">
                      <span aria-hidden="true">⌕</span>
                      <input
                        type="search"
                        value={mcpQuery}
                        placeholder={ui('cap.admin.searchMcp')}
                        aria-label={ui('cap.admin.searchMcp')}
                        data-testid="settings-mcp-search"
                        onChange={(event) => {
                          setMcpQuery(event.target.value);
                          setMcpLimit(PAGE_SIZE);
                        }}
                      />
                    </label>
                    <span className="settings-admin-limit" data-testid="settings-mcp-limit">
                      {ui('cap.admin.showing', { v1: shownMcp.length, v2: mcpRows.length })}
                    </span>
                  </div>

                  {mcpRows.length === 0 ? (
                    <div className="settings-admin-empty" data-testid="settings-mcp-nomatch">
                      <span>{ui('cap.admin.noMatch')}</span>
                      <button
                        type="button"
                        className="button settings-admin-refresh"
                        onClick={() => {
                          setMcpQuery('');
                          setMcpLimit(PAGE_SIZE);
                        }}
                      >
                        {ui('cap.admin.clearSearch')}
                      </button>
                    </div>
                  ) : (
                    <ul className="settings-admin-list">
                      {shownMcp.map((server) => (
                        <li
                          key={server.name}
                          className={[
                            'settings-admin-card',
                            'settings-admin-card-mcp',
                            server.enabled ? 'is-enabled' : 'is-disabled',
                            removingMcp === server.name ? 'is-confirming' : '',
                          ]
                            .filter(Boolean)
                            .join(' ')}
                        >
                          <span className="settings-admin-state-dot" aria-hidden="true" />
                          <div className="settings-admin-card-body">
                            <div className="settings-admin-card-head">
                              <strong className="settings-admin-name">{server.name}</strong>
                              <span className={server.enabled ? 'settings-badge settings-badge-accent' : 'settings-badge'}>
                                {server.enabled ? ui('cap.mcp.enabled') : ui('cap.mcp.disabled')}
                              </span>
                              <span className="settings-admin-transport">{server.transport}</span>
                            </div>
                            <code className="settings-admin-command" title={server.url || server.command.join(' ')}>
                              {server.url || server.command.join(' ')}
                            </code>
                            <span className={server.complete ? 'settings-admin-readiness' : 'settings-admin-readiness is-error'}>
                              {server.problem || (server.complete ? ui('cap.mcp.configured') : ui('cap.mcp.incomplete'))}
                            </span>
                            {mcpProbes[server.name] === undefined ||
                            mcpProbes[server.name] === null ? null : (
                              <div
                                className={
                                  mcpProbes[server.name]?.ok
                                    ? 'settings-admin-probe is-ok'
                                    : 'settings-admin-probe is-error'
                                }
                                data-testid={`settings-mcp-probe-result-${server.name}`}
                              >
                                <div className="settings-admin-probe-head">
                                  <span>
                                    {mcpProbes[server.name]?.status === 'connected'
                                      ? ui('cap.mcp.probe.connected')
                                      : mcpProbes[server.name]?.status === 'unauthorized'
                                        ? ui('cap.mcp.probe.unauthorized')
                                        : mcpProbes[server.name]?.status === 'disabled'
                                          ? ui('cap.mcp.probe.disabled')
                                          : ui('cap.mcp.probe.error')}
                                  </span>
                                  <small>
                                    {ui('cap.mcp.probe.elapsed', {
                                      v1: String(mcpProbes[server.name]?.elapsedMs ?? 0),
                                    })}
                                  </small>
                                </div>
                                {mcpProbes[server.name]?.serverName ? (
                                  <p>
                                    {ui('cap.mcp.probe.identity', {
                                      v1: mcpProbes[server.name]?.serverName ?? '',
                                      v2: mcpProbes[server.name]?.serverVersion ?? '',
                                    })}
                                  </p>
                                ) : null}
                                {mcpProbes[server.name]?.error ? (
                                  <code className="settings-admin-probe-error">
                                    {mcpProbes[server.name]?.error}
                                  </code>
                                ) : null}
                                {mcpProbes[server.name]?.tools.length === 0 ? null : (
                                  <div className="settings-admin-tools">
                                    <strong>
                                      {ui('cap.mcp.probe.tools', {
                                        v1: String(mcpProbes[server.name]?.tools.length ?? 0),
                                      })}
                                    </strong>
                                    <ul>
                                      {mcpProbes[server.name]?.tools.map((tool) => (
                                        <li key={tool.name} className={tool.allowed ? undefined : 'is-blocked'}>
                                          <code>{tool.name}</code>
                                          {tool.allowed ? null : (
                                            <em className="settings-admin-tool-blocked">
                                              {ui('cap.mcp.probe.blocked')}
                                            </em>
                                          )}
                                          {tool.description ? <span>{tool.description}</span> : null}
                                        </li>
                                      ))}
                                    </ul>
                                  </div>
                                )}
                              </div>
                            )}
                            {server.oauth ? (
                              <div className="settings-admin-oauth" data-testid={`settings-mcp-oauth-${server.name}`}>
                                <span>
                                  {mcpOAuth[server.name] === undefined ||
                                  mcpOAuth[server.name] === null
                                    ? ui('cap.mcp.oauth.unknown')
                                    : mcpOAuth[server.name]?.authorized
                                      ? ui('cap.mcp.oauth.authorized')
                                      : ui('cap.mcp.oauth.unauthorized')}
                                </span>
                                {mcpOAuth[server.name]?.error ? (
                                  <code>{mcpOAuth[server.name]?.error}</code>
                                ) : null}
                                <button
                                  type="button"
                                  className="button settings-admin-card-action"
                                  disabled={busy !== null}
                                  onClick={() => void readMcpOAuth(server.name)}
                                >
                                  {ui('cap.mcp.oauth.refresh')}
                                </button>
                                {mcpOAuth[server.name]?.authorized ? (
                                  <button
                                    type="button"
                                    className="button settings-admin-card-action"
                                    disabled={busy !== null}
                                    onClick={() => void logoutMcpOAuth(server.name)}
                                  >
                                    {ui('cap.mcp.oauth.logout')}
                                  </button>
                                ) : (
                                  <button
                                    type="button"
                                    className="button settings-admin-card-action is-enable"
                                    disabled={busy !== null}
                                    onClick={() => void startMcpOAuth(server.name)}
                                  >
                                    {ui('cap.mcp.oauth.login')}
                                  </button>
                                )}
                              </div>
                            ) : null}
                          </div>
                          <div className="settings-admin-actions">
                            <button
                              type="button"
                              className="button settings-admin-card-action"
                              data-testid={`settings-mcp-probe-${server.name}`}
                              disabled={busy !== null}
                              onClick={() => void probeMcp(server.name)}
                            >
                              {busy === `mcp-probe:${server.name}`
                                ? ui('cap.mcp.probing')
                                : ui('cap.mcp.probe.action')}
                            </button>
                            <button
                              type="button"
                              className="button settings-admin-card-action"
                              data-testid={`settings-mcp-edit-${server.name}`}
                              disabled={busy !== null}
                              onClick={() => setMcpEditor({ mode: 'edit', entry: server })}
                            >
                              {ui('编辑')}
                            </button>
                            <button
                              type="button"
                              className={
                                server.enabled
                                  ? 'button settings-admin-card-action'
                                  : 'button settings-admin-card-action is-enable'
                              }
                              disabled={busy !== null}
                              onClick={() =>
                                void perform(
                                  `mcp:${server.name}`,
                                  () => client.setMcpEnabled(server.name, !server.enabled),
                                  readMcp,
                                )
                              }
                            >
                              {server.enabled ? ui('停用') : ui('启用')}
                            </button>
                            {removingMcp === server.name ? (
                              <div
                                className="settings-admin-confirm"
                                role="group"
                                aria-label={ui('cap.admin.removeConfirm', { v1: server.name })}
                                data-testid={`settings-mcp-confirm-${server.name}`}
                              >
                                <span>{ui('cap.admin.removeConfirm', { v1: server.name })}</span>
                                <button
                                  type="button"
                                  className="button settings-admin-card-action settings-admin-action-danger"
                                  data-testid={`settings-mcp-remove-${server.name}`}
                                  disabled={busy !== null}
                                  onClick={() => {
                                    setRemovingMcp(null);
                                    void perform(
                                      `mcp-remove:${server.name}`,
                                      () => client.removeMcp(server.name),
                                      readMcp,
                                      ui('cap.admin.removed', { v1: server.name }),
                                    );
                                  }}
                                >
                                  {ui('cap.admin.confirmRemove')}
                                </button>
                                <button
                                  type="button"
                                  className="button settings-admin-card-action"
                                  disabled={busy !== null}
                                  onClick={() => setRemovingMcp(null)}
                                >
                                  {ui('取消')}
                                </button>
                              </div>
                            ) : (
                              <button
                                type="button"
                                className="button settings-admin-card-action settings-admin-action-danger"
                                data-testid={`settings-mcp-delete-${server.name}`}
                                disabled={busy !== null}
                                onClick={() => setRemovingMcp(server.name)}
                              >
                                {ui('删除')}
                              </button>
                            )}
                          </div>
                          {mcpEditor?.mode === 'edit' && mcpEditor.entry?.name === server.name ? (
                            <McpEditor
                              key={`mcp-edit-${server.name}`}
                              mode="edit"
                              entry={server}
                              busy={busy === `mcp-update:${server.name}`}
                              onCancel={() => setMcpEditor(null)}
                              onSubmit={(request) => {
                                void perform(
                                  `mcp-update:${server.name}`,
                                  () => client.updateMcp(server.name, request),
                                  async () => {
                                    setMcpEditor(null);
                                    await readMcp();
                                  },
                                  ui('cap.mcp.saved', { v1: server.name }),
                                );
                              }}
                            />
                          ) : null}
                        </li>
                      ))}
                    </ul>
                  )}

                  {mcpRest > 0 ? (
                    <button
                      type="button"
                      className="button settings-admin-more"
                      data-testid="settings-mcp-more"
                      onClick={() => setMcpLimit((limit) => limit + PAGE_SIZE)}
                    >
                      {ui('cap.admin.more', { v1: mcpRest })}
                    </button>
                  ) : null}
                </>
              )}

              {mcpEditor === null ? (
                <div className="settings-capability-examples" data-testid="settings-mcp-examples">
                  <div className="settings-capability-examples-copy">
                    <strong>{ui('cap.mcp.examples.title')}</strong>
                    <p>{ui('cap.mcp.examples.hint')}</p>
                  </div>
                  <div className="settings-capability-example-list">
                    {MCP_EXAMPLES.map((example) => (
                      <button
                        key={example.id}
                        type="button"
                        className={
                          example.id === 'own-server'
                            ? 'settings-capability-example is-develop'
                            : 'settings-capability-example'
                        }
                        data-testid={`settings-mcp-example-${example.id}`}
                        title={localized(example.summary)}
                        disabled={busy !== null}
                        onClick={() => startMcpExample(example.id)}
                      >
                        <span className="settings-capability-example-mark" aria-hidden="true">+</span>
                        {localized(example.label)}
                      </button>
                    ))}
                  </div>
                </div>
              ) : null}

              {mcpEditor === null || mcpEditor.mode !== 'add' ? (
                <div className="settings-admin-install-actions">
                  <button
                    type="button"
                    className="button settings-admin-submit"
                    data-testid="settings-mcp-add"
                    disabled={busy !== null}
                    onClick={() => setMcpEditor({ mode: 'add', entry: null })}
                  >
                    {ui('cap.mcp.add')}
                  </button>
                </div>
              ) : (
                <McpEditor
                  key={`mcp-add-${mcpEditor.seed?.name ?? 'blank'}`}
                  mode="add"
                  entry={null}
                  seed={mcpEditor.seed}
                  busy={busy === 'mcp-install'}
                  onCancel={() => setMcpEditor(null)}
                  onSubmit={(request) => {
                    void perform(
                      'mcp-install',
                      () => client.installMcp(request),
                      async () => {
                        setMcpEditor(null);
                        await readMcp();
                      },
                      ui('cap.mcp.added', { v1: request.name }),
                    );
                  }}
                />
              )}
            </>
          )}
        </div>
      </details>
      )}
    </section>
  );
}
