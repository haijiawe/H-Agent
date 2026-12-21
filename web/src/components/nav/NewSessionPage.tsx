// New-session page: one box to type in, three small choices, one button.
//
// The shape is deliberately DSH/Morrow-flavoured: opening the app lands on a
// composer, not on a form. Everything that used to be a card grid (workbench,
// preset, approval) is a native select on one line, and the folder lives in the
// conversation column — so the first screen asks for the only thing it cannot
// guess, the task itself.
//
// Presentation only: packs and every outcome arrive as props. The page never
// calls the server, so "creating" and "createError" are shown exactly as the
// owner reports them.
import { useEffect, useRef, useState } from 'react';
import type { WorkbenchInfo } from '../../api/core/protocol';
import type { AgentApi } from '../../api/core/client';
import type { AgentPreset } from '../../state/presets/agentPresets';
import type { NewSessionDefaults } from '../../state/preferences/preferences';
import { visibleWorkbenches } from '../../state/workspace/workbenchPolicy';
import { ModelChip } from '../ui/ModelChip';
import { PluginSlot, PluginWidgetBoard } from '../../plugins/runtime';
import { workspaceName } from './format';
import '../../styles/shell/nav.css';
import { t as ui, workbenchDescription, workbenchName } from '../../i18n';


export interface CreateRequest {
  workspace: string;
  workbench: string;
  model: string;
  /**
   * The approval mode chosen on this page, or an empty string when the server
   * did not expose a choice. The caller omits it in that case so the process
   * default applies instead of a mode this page invented.
   */
  approve: string;
  /** What the session should do first. Empty means "just open a session". */
  prompt: string;
}

export interface NewSessionPageProps {
  packs: WorkbenchInfo[];
  /** Approval modes the server lets a new session choose; empty means no choice. */
  approvals: string[];
  /** The mode a create that names none runs under. */
  defaultApprove: string;
  loading: boolean;
  error: string | null;
  creating: boolean;
  createError: string | null;
  /**
   * The folder this session will run in. It is chosen in the conversation
   * column, next to the list it will appear in — this page only reports it, so
   * there is no second box that could disagree with the column.
   */
  workspace: string;
  /** Folders the app already knows, offered as one-click context switches. */
  workspaces?: string[];
  /** Opens the platform folder chooser from this page, not only the sidebar. */
  onPickWorkspace?: () => void;
  workspacePicking?: boolean;
  workspaceError?: string | null;
  onChooseWorkspace?: (path: string) => void;
  defaultSlug: string;
  /** 本机保存的智能体预设；空数组表示没有预设，页面不画这一项。 */
  presets?: readonly AgentPreset[];
  /** 新会话开始时自动套用的预设；null 表示从默认工作台开始。 */
  defaultPresetId?: string | null;
  /**
   * 设置页里保存的新会话默认值。工作台和模型由智能体预设负责；
   * 这里只套用审批模式，且只在服务端给出的 approvals 里取值。
   */
  defaults?: NewSessionDefaults;
  /**
   * Live upstream catalogue, for the real model picker. Omitted by tests and by
   * any caller that has no client; the field then stays a text input.
   */
  modelApi?: Pick<AgentApi, 'providerCatalog' | 'selectModel' | 'currentModel'>;
  onCreate: (req: CreateRequest) => void;
  onRetry: () => void;
}

/**
 * canCreate is the one rule behind the button's disabled state: there is a pack
 * to ask for, an absolute-looking workspace, something to do and no create
 * already in flight. "Absolute-looking" is all a browser can honestly check —
 * whether the path exists is the server's answer, and it arrives as createError.
 */
export function looksAbsoluteWorkspace(value: string): boolean {
  const trimmed = value.trim();
  return trimmed !== '' && /^([A-Za-z]:[\\/]|\\\\|\/)/.test(trimmed);
}

export function canCreate(input: {
  pack: WorkbenchInfo | undefined;
  workspace: string;
  creating: boolean;
  prompt: string;
}): boolean {
  if (input.creating || input.pack === undefined) return false;
  if (input.prompt.trim() === '') return false;
  return looksAbsoluteWorkspace(input.workspace);
}

function approvalLabel(mode: string): string {
  const key = `new.approval.${mode}`;
  const label = ui(key);
  return label === key ? mode : label;
}

function packLabel(pack: WorkbenchInfo): string {
  return pack.builtin ? workbenchName(pack.slug, pack.name) : pack.name;
}

function packDescription(pack: WorkbenchInfo): string {
  if (pack.description.trim() === '') return ui('dyn.1d6c210a59');
  return pack.builtin ? workbenchDescription(pack.slug, pack.description) : pack.description;
}

export function NewSessionPage(props: NewSessionPageProps) {
  const {
    packs: catalogPacks,
    approvals,
    defaultApprove,
    loading,
    error,
    creating,
    createError,
    workspace,
    defaultSlug,
    defaults,
    modelApi,
  } = props;
  // Hide the retired chat/writing built-ins without deleting a user's custom
  // packs: the catalog can still carry them, but the first screen only offers
  // General and Coding.
  const packs = visibleWorkbenches(catalogPacks);
  const presetList = props.presets ?? [];
  const defaultPresetId = props.defaultPresetId ?? null;
  const knownSlugs = new Set(packs.map((pack) => pack.slug));
  const defaultPreset = presetList.find(
    (preset) => preset.id === defaultPresetId && knownSlugs.has(preset.workbench),
  ) ?? null;
  const presetChoices = presetList.filter((preset) => knownSlugs.has(preset.workbench));

  const [text, setText] = useState('');
  const [chosen, setChosen] = useState<string | null>(null);
  const [chosenPreset, setChosenPreset] = useState<string | null>(null);
  const [presetTouched, setPresetTouched] = useState(false);
  const [model, setModel] = useState('');
  const [approve, setApprove] = useState('');
  const defaultsApplied = useRef(false);
  const box = useRef<HTMLTextAreaElement | null>(null);

  // 打开就能打字：光标在框里，不用先找输入处。
  useEffect(() => {
    box.current?.focus();
  }, []);

  // 预设和默认值都是本地同步数据，工作台目录却可能还在路上。等目录到了再套：
  // 默认预设决定工作台与模型；用户只要动过相关字段，presetTouched 就把这次自动
  // 套用关掉，不覆盖他刚填的值。工作区不在这里——它由左栏决定。
  useEffect(() => {
    if (defaultsApplied.current || packs.length === 0) return;
    defaultsApplied.current = true;
    if (!presetTouched && defaultPreset !== null) {
      setChosenPreset(defaultPreset.id);
      setChosen(defaultPreset.workbench);
      setModel(defaultPreset.model);
    }
    if (defaults !== undefined && approvals.includes(defaults.approve)) {
      setApprove(defaults.approve);
    }
  }, [approvals, defaultPreset, defaults, packs.length, presetTouched]);

  const activePreset = presetList.find(
    (preset) => preset.id === chosenPreset && knownSlugs.has(preset.workbench),
  ) ?? null;

  // A slug the catalog does not offer is not a choice: the server would refuse
  // it, so the page falls back to the default rather than previewing a failure.
  const picked = packs.find((pack) => pack.slug === chosen);
  const selected = picked ?? packs.find((pack) => pack.slug === defaultSlug) ?? packs[0];
  const approval = approvals.includes(approve)
    ? approve
    : approvals.includes(defaultApprove)
      ? defaultApprove
      : approvals[0] ?? '';
  const trimmed = workspace.trim();
  const workspaceInvalid = trimmed !== '' && !looksAbsoluteWorkspace(trimmed);
  const canSubmit = canCreate({ pack: selected, workspace, creating, prompt: text });

  const builtin = packs.filter((pack) => pack.builtin);
  const custom = packs.filter((pack) => !pack.builtin);
  // Only once the catalog has loaded: while it is loading, "no packs" is not
  // yet a fact, and saying so early would be a claim this page cannot keep.
  const emptyCatalog = !loading && error === null && packs.length === 0;

  const pickWorkbench = (slug: string): void => {
    setChosen(slug);
    setPresetTouched(true);
    if (activePreset === null || activePreset.workbench !== slug) setChosenPreset(null);
  };

  const changeModel = (value: string): void => {
    setModel(value);
    setPresetTouched(true);
    if (activePreset !== null && activePreset.model !== value) setChosenPreset(null);
  };

  const applyPreset = (id: string): void => {
    setPresetTouched(true);
    if (id === '') {
      setChosenPreset(null);
      return;
    }
    const preset = presetChoices.find((item) => item.id === id);
    if (preset === undefined) return;
    setChosenPreset(preset.id);
    setChosen(preset.workbench);
    setModel(preset.model);
  };

  const submit = (): void => {
    if (!canSubmit || selected === undefined) return;
    props.onCreate({
      workspace: trimmed,
      workbench: selected.slug,
      model: model.trim(),
      approve: approval,
      prompt: text.trim(),
    });
  };

  return (
    <section className="nav-new-page" aria-label={ui('ui.db44360cd0')}>
      <div className="nav-start">
        <header className="nav-start-head">
          <span className="nav-new-kicker">{ui('ui.db44360cd0')}</span>
          <h1>{ui('想做什么？')}</h1>
        </header>

        {props.onPickWorkspace === undefined ? null : (
          <section className="nav-start-workspace" data-testid="new-workspace">
            <div className="nav-start-workspace-copy">
              <span className="nav-start-workspace-kicker">{ui('工作区')}</span>
              <span className="nav-start-workspace-hint">
                {trimmed === ''
                  ? ui('先选一个文件夹；之后每条会话都在其中读写文件。')
                  : ui('这个会话将在这个文件夹里工作。')}
              </span>
            </div>
            <button
              type="button"
              className={`nav-start-workspace-pick${trimmed === '' ? ' is-empty' : ''}`}
              data-testid="new-workspace-pick"
              title={trimmed === '' ? ui('选择一个文件夹作为工作区') : trimmed}
              aria-label={
                trimmed === ''
                  ? ui('选择工作区文件夹')
                  : ui('当前工作区 {v1}，点击更换', { v1: trimmed })
              }
              disabled={props.workspacePicking === true}
              onClick={props.onPickWorkspace}
            >
              <span className="nav-folder" aria-hidden="true" />
              <span className="nav-start-workspace-name">
                {trimmed === '' ? ui('选择文件夹') : workspaceName(trimmed) || trimmed}
              </span>
              <span className="nav-start-workspace-change">
                {props.workspacePicking === true
                  ? ui('等待选择…')
                  : trimmed === ''
                    ? ui('选择')
                    : ui('更换文件夹')}
              </span>
            </button>
            {(props.workspaces ?? []).filter((path) => path !== trimmed).length > 0 && (
              <div className="nav-start-workspace-recent" aria-label={ui('最近使用')}>
                {(props.workspaces ?? [])
                  .filter((path) => path !== trimmed)
                  .slice(0, 3)
                  .map((path) => (
                    <button
                      key={path}
                      type="button"
                      className="nav-start-workspace-chip mono"
                      title={path}
                      onClick={() => props.onChooseWorkspace?.(path)}
                    >
                      {workspaceName(path) || path}
                    </button>
                  ))}
              </div>
            )}
            {props.workspaceError === undefined || props.workspaceError === null ? null : (
              <p className="nav-start-workspace-error" role="alert">{props.workspaceError}</p>
            )}
          </section>
        )}

        {loading && (
          <p className="nav-note" role="status">{ui('ui.52797eab69')}</p>
        )}

        {error !== null && (
          <div className="nav-error" role="alert">
            <p className="nav-note">{ui('ui.f0303266ab')}</p>
            <p className="nav-error-detail">{error}</p>
            <button type="button" className="nav-retry" onClick={props.onRetry}>{ui('ui.e2d53a6d3a')}</button>
          </div>
        )}

        {emptyCatalog && (
          <p className="nav-note nav-note-standalone">{ui('ui.e9b74d4761')}</p>
        )}

        {!loading && error === null && packs.length > 0 && (
          <>
          <form
            className="nav-start-form"
            onSubmit={(event) => {
              event.preventDefault();
              submit();
            }}
          >
            <textarea
              ref={box}
              className="nav-start-input"
              data-testid="new-prompt"
              rows={3}
              value={text}
              placeholder={ui('描述你要做的事，Enter 开始，Shift+Enter 换行')}
              aria-label={ui('要做什么')}
              spellCheck={false}
              onChange={(event) => setText(event.currentTarget.value)}
              onKeyDown={(event) => {
                // Enter sends; Shift+Enter keeps the newline. An IME composing a
                // Chinese word also fires Enter — that key belongs to the IME.
                if (event.key !== 'Enter' || event.shiftKey) return;
                if (event.nativeEvent.isComposing) return;
                event.preventDefault();
                submit();
              }}
            />

            <div className="nav-start-bar">
              <PluginSlot
                name="composer.left"
                props={{
                  draft: text,
                  insertText: (value: string) => setText(text.trim() === '' ? value : `${text.trimEnd()} ${value}`),
                }}
              />
              {presetChoices.length > 0 && (
                <label className="nav-start-field">
                  <span className="nav-start-label">{ui('new.preset')}</span>
                  <select
                    className="nav-start-select"
                    data-testid="new-preset"
                    value={chosenPreset ?? ''}
                    onChange={(event) => applyPreset(event.currentTarget.value)}
                  >
                    <option value="">{ui('new.preset.custom')}</option>
                    {presetChoices.map((preset) => (
                      <option key={preset.id} value={preset.id}>{preset.name}</option>
                    ))}
                  </select>
                </label>
              )}

              <label className="nav-start-field">
                <span className="nav-start-label">{ui('工作台')}</span>
                <select
                  className="nav-start-select"
                  data-testid="new-workbench"
                  value={selected?.slug ?? ''}
                  onChange={(event) => pickWorkbench(event.currentTarget.value)}
                >
                  {builtin.length > 0 && (
                    <optgroup label={ui('ui.09ceea7644')}>
                      {builtin.map((pack) => (
                        <option key={pack.slug} value={pack.slug}>
                          {packLabel(pack)}
                          {pack.slug === defaultSlug ? ` · ${ui('ui.c8d09cf955')}` : ''}
                        </option>
                      ))}
                    </optgroup>
                  )}
                  {custom.length > 0 && (
                    <optgroup label={ui('ui.c493338e8c')}>
                      {custom.map((pack) => (
                        <option key={pack.slug} value={pack.slug}>{packLabel(pack)}</option>
                      ))}
                    </optgroup>
                  )}
                </select>
              </label>

              {approvals.length > 0 && (
                <label className="nav-start-field">
                  <span className="nav-start-label">{ui('审批')}</span>
                  <select
                    className="nav-start-select"
                    data-testid="new-approval"
                    value={approval}
                    onChange={(event) => setApprove(event.currentTarget.value)}
                  >
                    {approvals.map((mode) => (
                      <option key={mode} value={mode}>{approvalLabel(mode)}</option>
                    ))}
                  </select>
                </label>
              )}

              <label className="nav-start-field nav-start-model">
                <span className="nav-start-label">{ui('ui.98fd0cbd9c')}</span>
                {modelApi === undefined ? (
                  <input
                    type="text"
                    className="nav-start-input-model mono"
                    data-testid="new-model"
                    value={model}
                    placeholder={ui('默认模型')}
                    aria-label={ui('ui.98fd0cbd9c')}
                    spellCheck={false}
                    onChange={(event) => changeModel(event.currentTarget.value)}
                  />
                ) : (
                  <ModelChip
                    api={modelApi}
                    value={model}
                    onChange={changeModel}
                    // 选中的模型要真的换掉这一进程的模型：只写进创建请求，
                    // 会话跑起来还是旧模型，这个选择就是个假入口。
                    persist={(next) => modelApi.selectModel(next).then((reply) => ({ model: reply.model }))}
                    allowDefault
                    testId="new-model"
                    className="nav-start-model-chip"
                  />
                )}
              </label>
              <PluginSlot
                name="conversation.input.model.options"
                props={{ model, setModel: changeModel, draft: text, context: 'new-session' }}
              />

              <PluginSlot
                name="composer.right"
                props={{
                  draft: text,
                  insertText: (value: string) => setText(text.trim() === '' ? value : `${text.trimEnd()} ${value}`),
                }}
              />
              <button type="submit" className="nav-start-go" disabled={!canSubmit}>
                {creating ? ui('dyn.f5fd2680d8') : ui('开始')}
              </button>
            </div>
            <PluginSlot name="composer.overlay" props={{ draft: text }} />

            <p className="nav-start-note muted">
              {props.onPickWorkspace === undefined ? (
                <span
                  className={`nav-start-where${trimmed === '' ? ' is-empty' : ''}${workspaceInvalid ? ' is-invalid' : ''}`}
                  title={trimmed === '' ? undefined : trimmed}
                  data-testid="new-where"
                >
                  {trimmed === ''
                    ? ui('dyn.b7b2e99bcf')
                    : workspaceInvalid
                      ? ui('ui.aecbe52138')
                      : trimmed}
                </span>
              ) : null}
              {selected !== undefined && (
                <>
                  {props.onPickWorkspace === undefined && (
                    <span className="nav-start-dot" aria-hidden="true">·</span>
                  )}
                  <span className="nav-start-desc" title={packDescription(selected)}>
                    {packDescription(selected)}
                  </span>
                </>
              )}
            </p>

            {createError !== null && (
              <p className="nav-create-error" role="alert">
                {createError}
              </p>
            )}
          </form>
          <PluginWidgetBoard />
          </>
        )}
      </div>
    </section>
  );
}
