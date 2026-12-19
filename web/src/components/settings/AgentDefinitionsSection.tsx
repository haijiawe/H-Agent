// 智能体定义：设置页里的服务端编辑面。
//
// 定义就是一份 `WORKBENCH.md`：提示词、工具范围、技能、专家、MCP 和模型覆盖
// 都写在同一个包里。列表来自 GET /api/workbenches，编辑器只为当前打开的那一份
// 再读一次正文；保存走 POST/PUT，服务端写盘后重扫并让下一次会话直接可选。
//
// 三个边界：
//   1. 内置包只读。要改就先克隆成自定义 slug，删除也只对自定义目录生效。
//   2. slug 是目录名，保存后不可改；改名等于新建。
//   3. 这里不提供“测试运行”。定义是否成立由服务端解析器在保存时判定，界面不猜。
import { useState } from 'react';
import type { WorkbenchDetail, WorkbenchDraft, WorkbenchInfo } from '../../api/core/types';
import {
  createWorkbench,
  removeWorkbench,
  saveWorkbench,
  workbenchDetail,
} from '../../api/workspace/workbenches';
import { t } from '../../i18n';
import { packGlyph } from '../ui/PackGlyph';
import { ModePluginConfigEditor } from './ModePluginConfigEditor';

export interface AgentDefinitionsSectionProps {
  packs: readonly WorkbenchInfo[];
  loading: boolean;
  error: string | null;
  onRetry(): void;
  /** Called after a create, save or delete so the page reloads its catalog. */
  onChanged(): void;
}

interface Draft {
  slug: string;
  name: string;
  description: string;
  emoji: string;
  dock: string;
  tabs: string;
  tools: string;
  deny: string;
  mcp: string;
  skills: string;
  experts: string;
  plugins: string;
  model: string;
  search: boolean;
  core: string;
  prompt: string;
}

const DOCKS = ['none', 'files', 'terminal', 'manuscript'] as const;
const SLUG = /^[a-z0-9][a-z0-9-]{0,63}$/;

function splitList(text: string): string[] {
  return text
    .split(/[,，\n]/)
    .map((item) => item.trim())
    .filter((item) => item !== '');
}

function joinList(values: readonly string[]): string {
  return values.join(', ');
}

function blank(): Draft {
  return {
    slug: '',
    name: '',
    description: '',
    emoji: '🤖',
    dock: 'none',
    tabs: '',
    tools: '*',
    deny: '',
    mcp: '',
    skills: '',
    experts: '',
    plugins: '',
    model: '',
    search: false,
    core: '',
    prompt: '',
  };
}

function fromDetail(pack: WorkbenchDetail, slug: string, name: string): Draft {
  return {
    slug,
    name,
    description: pack.description,
    emoji: pack.emoji,
    dock: pack.dock,
    tabs: joinList(pack.tabs),
    tools: joinList(pack.tools),
    deny: joinList(pack.deny),
    mcp: joinList(pack.mcp),
    skills: joinList(pack.skills),
    experts: joinList(pack.experts),
    plugins: joinList(pack.plugins ?? []),
    model: pack.model,
    search: pack.search,
    core: joinList(pack.core),
    prompt: pack.prompt,
  };
}

function payload(draft: Draft): WorkbenchDraft {
  return {
    slug: draft.slug.trim(),
    name: draft.name.trim(),
    description: draft.description.trim(),
    emoji: draft.emoji.trim(),
    dock: draft.dock,
    tabs: splitList(draft.tabs),
    tools: splitList(draft.tools),
    deny: splitList(draft.deny),
    mcp: splitList(draft.mcp),
    skills: splitList(draft.skills),
    experts: splitList(draft.experts),
    plugins: splitList(draft.plugins),
    model: draft.model.trim(),
    search: draft.search,
    core: splitList(draft.core),
    prompt: draft.prompt,
  };
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function summary(values: readonly string[]): string {
  if (values.length === 0) return '—';
  if (values.length === 1 && values[0] === '*') return t('全部');
  return values.join(', ');
}

export function AgentDefinitionsSection({
  packs,
  loading,
  error,
  onRetry,
  onChanged,
}: AgentDefinitionsSectionProps) {
  const [draft, setDraft] = useState<Draft | null>(null);
  const [creating, setCreating] = useState(false);
  const [viewing, setViewing] = useState<{
    slug: string;
    name: string;
    detail: WorkbenchDetail;
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [pluginsFor, setPluginsFor] = useState<{ slug: string; name: string } | null>(null);

  const close = (): void => {
    if (busy) return;
    setDraft(null);
    setCreating(false);
    setProblem(null);
  };

  const startCreate = (): void => {
    setDraft(blank());
    setCreating(true);
    setNotice(null);
    setProblem(null);
  };

  const startView = async (pack: WorkbenchInfo): Promise<void> => {
    setNotice(null);
    setProblem(null);
    setBusy(true);
    try {
      const detail = await workbenchDetail(pack.slug);
      setViewing({ slug: pack.slug, name: pack.name, detail });
    } catch (failure) {
      setProblem(errorText(failure));
    } finally {
      setBusy(false);
    }
  };

  const startEdit = async (pack: WorkbenchInfo): Promise<void> => {
    setNotice(null);
    setProblem(null);
    setBusy(true);
    try {
      const detail = await workbenchDetail(pack.slug);
      setDraft(fromDetail(detail, pack.slug, pack.name));
      setCreating(false);
    } catch (failure) {
      setProblem(errorText(failure));
    } finally {
      setBusy(false);
    }
  };

  const startClone = async (pack: WorkbenchInfo): Promise<void> => {
    setNotice(null);
    setProblem(null);
    setBusy(true);
    try {
      const detail = await workbenchDetail(pack.slug);
      const suffix = '-copy';
      const slug = `${pack.slug.slice(0, Math.max(1, 64 - suffix.length))}${suffix}`;
      setDraft(fromDetail(detail, slug, t('{v1} 副本', { v1: pack.name })));
      setCreating(true);
    } catch (failure) {
      setProblem(errorText(failure));
    } finally {
      setBusy(false);
    }
  };

  const save = async (): Promise<void> => {
    if (draft === null) return;
    const body = payload(draft);
    if (!SLUG.test(body.slug)) {
      setProblem(t('slug 只能用小写字母、数字和短横线，1–64 位，并以字母或数字开头。'));
      return;
    }
    if (body.name === '') {
      setProblem(t('名称不能为空。'));
      return;
    }
    if (body.tools.length === 0) {
      setProblem(t('至少写一个工具；要允许全部工具就写 *。'));
      return;
    }
    setBusy(true);
    setProblem(null);
    try {
      const saved = creating
        ? await createWorkbench(body)
        : await saveWorkbench(body.slug, { ...body, slug: draft.slug.trim() });
      setNotice(t('已保存 {v1}；下一轮对话即生效，新会话也可以选择它。', { v1: saved.slug }));
      setDraft(null);
      setCreating(false);
      onChanged();
    } catch (failure) {
      setProblem(errorText(failure));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (slug: string): Promise<void> => {
    setBusy(true);
    setProblem(null);
    try {
      await removeWorkbench(slug);
      setNotice(t('已删除 {v1}。', { v1: slug }));
      setConfirming(null);
      onChanged();
    } catch (failure) {
      setProblem(errorText(failure));
    } finally {
      setBusy(false);
    }
  };

  if (pluginsFor !== null) {
    return (
      <ModePluginConfigEditor
        slug={pluginsFor.slug}
        name={pluginsFor.name}
        onBack={() => setPluginsFor(null)}
      />
    );
  }

  if (draft !== null) {
    return (
      <section className="settings-general-block" data-testid="agent-definition-editor">
        <div className="settings-general-head">
          <h3>{creating ? t('新建智能体定义') : t('编辑 {v1}', { v1: draft.slug })}</h3>
          <p>{t('保存时会写回工作台根下的 WORKBENCH.md，并由同一个解析器校验。')}</p>
        </div>
        {problem !== null && (
          <p className="settings-error" role="alert" data-testid="agent-definition-error">
            {problem}
          </p>
        )}
        <div className="settings-form-grid settings-form-grid-single">
          <label className="settings-field">
            <span className="settings-label">{t('slug（目录名，保存后不可改）')}</span>
            <input
              className="settings-input"
              data-testid="agent-definition-slug"
              value={draft.slug}
              disabled={!creating || busy}
              onChange={(event) => {
                setDraft({ ...draft, slug: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('名称')}</span>
            <input
              className="settings-input"
              data-testid="agent-definition-name"
              value={draft.name}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, name: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('说明')}</span>
            <input
              className="settings-input"
              value={draft.description}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, description: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('图标')}</span>
            <input
              className="settings-input"
              value={draft.emoji}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, emoji: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('Dock 页面')}</span>
            <select
              className="settings-select"
              value={draft.dock}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, dock: event.currentTarget.value });
              }}
            >
              {DOCKS.map((dock) => (
                <option key={dock} value={dock}>{dock}</option>
              ))}
            </select>
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('Tabs（逗号分隔）')}</span>
            <input
              className="settings-input"
              value={draft.tabs}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, tabs: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('工具（* 或逗号分隔）')}</span>
            <input
              className="settings-input"
              data-testid="agent-definition-tools"
              value={draft.tools}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, tools: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('拒绝的工具')}</span>
            <input
              className="settings-input"
              value={draft.deny}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, deny: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('MCP 服务器（空=全部）')}</span>
            <input
              className="settings-input"
              value={draft.mcp}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, mcp: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('技能（逗号分隔）')}</span>
            <input
              className="settings-input"
              value={draft.skills}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, skills: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('专家（逗号分隔）')}</span>
            <input
              className="settings-input"
              value={draft.experts}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, experts: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('插件（逗号分隔，内置或已安装的外部插件名）')}</span>
            <input
              className="settings-input"
              data-testid="agent-definition-plugins"
              value={draft.plugins}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, plugins: event.currentTarget.value });
              }}
            />
          </label>
          <label className="settings-field">
            <span className="settings-label">{t('模型覆盖（空=跟随进程）')}</span>
            <input
              className="settings-input"
              value={draft.model}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, model: event.currentTarget.value });
              }}
            />
          </label>
        </div>
        <label className="settings-check settings-check-wide">
          <input
            type="checkbox"
            checked={draft.search}
            disabled={busy}
            onChange={(event) => {
              setDraft({ ...draft, search: event.currentTarget.checked });
            }}
          />
          <span>{t('搜索模式：先只展示 Core 工具，其余通过 tool_search 按需加载')}</span>
        </label>
        {draft.search && (
          <label className="settings-field">
            <span className="settings-label">{t('Core 工具（逗号分隔）')}</span>
            <input
              className="settings-input"
              value={draft.core}
              disabled={busy}
              onChange={(event) => {
                setDraft({ ...draft, core: event.currentTarget.value });
              }}
            />
          </label>
        )}
        <label className="settings-field">
          <span className="settings-label">{t('系统提示词')}</span>
          <textarea
            className="input settings-admin-textarea is-body"
            data-testid="agent-definition-prompt"
            value={draft.prompt}
            disabled={busy}
            onChange={(event) => {
              setDraft({ ...draft, prompt: event.currentTarget.value });
            }}
          />
        </label>
        <div className="settings-actions">
          <button type="button" className="button" onClick={close} disabled={busy}>
            {t('取消')}
          </button>
          <button
            type="button"
            className="button button-primary"
            data-testid="agent-definition-save"
            onClick={() => void save()}
            disabled={busy}
          >
            {busy ? t('保存中…') : t('保存')}
          </button>
        </div>
      </section>
    );
  }

  if (viewing !== null) {
    const { detail } = viewing;
    const modeLabel = detail.ptcRoot
      ? t('PTC 根模式：只向模型暴露 run_script，其他工具在脚本内调用')
      : detail.search
        ? t('搜索模式：先展示 Core 工具，其余通过 tool_search 按需加载')
        : t('完整工具面：直接展示全部允许工具的 schema');
    const plugins = detail.pluginDetails ?? [];
    return (
      <section
        className="settings-general-block"
        data-testid="agent-definition-config"
        data-slug={viewing.slug}
      >
        <div className="settings-general-head">
          <h3>{t('查看配置 · {v1}', { v1: viewing.name })}</h3>
          <p>
            <code className="settings-pack-code">{detail.slug}</code> · {detail.path}
          </p>
        </div>
        <p className="settings-pack-facts">
          <span>{t('运行模式 {v1}', { v1: modeLabel })}</span>
          <span>{t('模型 {v1}', { v1: detail.model || t('跟随进程') })}</span>
          <span>{t('搜索模式 {v1}', { v1: detail.search ? t('开') : t('关') })}</span>
        </p>
        <p className="settings-pack-facts">
          <span>{t('允许工具 {v1}', { v1: summary(detail.tools) })}</span>
          <span>{t('拒绝工具 {v1}', { v1: summary(detail.deny) })}</span>
          <span>{t('MCP {v1}', { v1: summary(detail.mcp) })}</span>
          <span>{t('技能 {v1}', { v1: summary(detail.skills) })}</span>
          <span>{t('专家 {v1}', { v1: summary(detail.experts) })}</span>
          {detail.search && <span>{t('Core {v1}', { v1: summary(detail.core) })}</span>}
        </p>
        <div className="settings-card-list">
          {plugins.length === 0 ? (
            <p className="settings-note">{t('没有组合插件。')}</p>
          ) : (
            plugins.map((plugin) => (
              <article
                className="settings-card"
                key={plugin.id}
                data-testid="agent-definition-config-plugin"
                data-plugin={plugin.id}
              >
                <div className="settings-card-title">
                  <span>{plugin.name}</span>
                  <code className="settings-pack-code">{plugin.id}</code>
                  {plugin.source && (
                    <span className="settings-badge">{plugin.source}</span>
                  )}
                  {plugin.status === 'missing' && (
                    <span className="settings-badge settings-badge-danger">{t('缺失')}</span>
                  )}
                  {plugin.mode && (
                    <span className="settings-badge settings-badge-accent">{plugin.mode}</span>
                  )}
                  {plugin.version && (
                    <span className="settings-pack-code">v{plugin.version}</span>
                  )}
                </div>
                <p className="settings-card-text">{plugin.description}</p>
                <p className="settings-pack-facts">
                  <span>{t('提供工具 {v1}', { v1: summary(plugin.tools) })}</span>
                  {plugin.permissions && plugin.permissions.length > 0 && (
                    <span>{t('权限 {v1}', { v1: summary(plugin.permissions) })}</span>
                  )}
                  {plugin.ui && (
                    <span>
                      {t('界面面板 {v1}', {
                        v1: plugin.ui.title || plugin.ui.entry,
                      })}
                    </span>
                  )}
                </p>
                {plugin.prompt && (
                  <pre className="input settings-admin-textarea is-body">{plugin.prompt}</pre>
                )}
              </article>
            ))
          )}
        </div>
        <label className="settings-field">
          <span className="settings-label">{t('角色提示词（含插件追加段）')}</span>
          <pre
            className="input settings-admin-textarea is-body"
            data-testid="agent-definition-config-prompt"
          >
            {detail.resolvedPrompt || detail.prompt}
          </pre>
        </label>
        <div className="settings-actions">
          <button
            type="button"
            className="button button-primary"
            data-testid="agent-definition-config-back"
            onClick={() => setViewing(null)}
            disabled={busy}
          >
            {t('返回')}
          </button>
        </div>
      </section>
    );
  }

  return (
    <div data-testid="agent-definitions">
      {notice !== null && (
        <p className="settings-note" role="status" data-testid="agent-definition-notice">
          {notice}
        </p>
      )}
      {problem !== null && (
        <p className="settings-error" role="alert">{problem}</p>
      )}
      <div className="settings-actions">
        <button
          type="button"
          className="button button-primary"
          data-testid="agent-definition-create"
          onClick={startCreate}
          disabled={busy}
        >
          {t('新建智能体')}
        </button>
      </div>
      {loading && packs.length === 0 ? (
        <p className="settings-note">{t('正在读取智能体定义…')}</p>
      ) : error !== null ? (
        <div className="settings-readonly" role="alert">
          <p className="settings-note">{t('定义清单读取失败：{v1}', { v1: error })}</p>
          <button type="button" className="button" onClick={onRetry}>{t('重试')}</button>
        </div>
      ) : packs.length === 0 ? (
        <p className="settings-note">{t('还没有智能体定义。新建一份，或从内置包克隆。')}</p>
      ) : (
        <div className="settings-card-list">
          {packs.map((pack) => (
            <article
              className="settings-card"
              key={pack.slug}
              data-testid="agent-definition-card"
              data-slug={pack.slug}
            >
              <div className="settings-card-title">
                <span aria-hidden="true">{packGlyph(pack)}</span>
                <span>{pack.name}</span>
                <span className={pack.builtin ? 'settings-badge' : 'settings-badge settings-badge-accent'}>
                  {t(pack.builtin ? '内置' : '自定义')}
                </span>
              </div>
              <p className="settings-card-text">{pack.description || t('没有说明。')}</p>
              <p className="settings-pack-facts">
                <span>{t('工具 {v1}', { v1: summary(pack.tools) })}</span>
                <span>{t('技能 {v1}', { v1: summary(pack.skills) })}</span>
                <span>{t('专家 {v1}', { v1: summary(pack.experts) })}</span>
                <span>{t('MCP {v1}', { v1: summary(pack.mcp ?? []) })}</span>
                <span>
                  {t('插件 {v1}', { v1: summary(pack.plugins ?? []) })}
                </span>
                {pack.ptcRoot && <span className="settings-badge settings-badge-accent">PTC</span>}
              </p>
              <p className="settings-pack-facts">
                <span>
                  slug <code className="settings-pack-code">{pack.slug}</code>
                </span>
                <span>{t('模型 {v1}', { v1: pack.model ? pack.model : t('跟随进程') })}</span>
              </p>
              <div className="settings-actions">
                <button
                  type="button"
                  className="button"
                  data-testid={`agent-definition-plugins-${pack.slug}`}
                  onClick={() => setPluginsFor({ slug: pack.slug, name: pack.name })}
                  disabled={busy}
                >
                  {t('插件配置')}
                </button>
                <button
                  type="button"
                  className="button"
                  data-testid={`agent-definition-config-${pack.slug}`}
                  onClick={() => void startView(pack)}
                  disabled={busy}
                >
                  {t('查看配置')}
                </button>
                {pack.builtin ? (
                  <button
                    type="button"
                    className="button"
                    data-testid={`agent-definition-clone-${pack.slug}`}
                    onClick={() => void startClone(pack)}
                    disabled={busy}
                  >
                    {t('克隆')}
                  </button>
                ) : (
                  <>
                    <button
                      type="button"
                      className="button"
                      data-testid={`agent-definition-edit-${pack.slug}`}
                      onClick={() => void startEdit(pack)}
                      disabled={busy}
                    >
                      {t('编辑')}
                    </button>
                    {confirming === pack.slug ? (
                      <>
                        <button
                          type="button"
                          className="button"
                          data-testid={`agent-definition-delete-confirm-${pack.slug}`}
                          onClick={() => void remove(pack.slug)}
                          disabled={busy}
                        >
                          {t('确认删除')}
                        </button>
                        <button type="button" className="button" onClick={() => setConfirming(null)}>
                          {t('取消')}
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        className="button"
                        data-testid={`agent-definition-delete-${pack.slug}`}
                        onClick={() => setConfirming(pack.slug)}
                        disabled={busy}
                      >
                        {t('删除')}
                      </button>
                    )}
                  </>
                )}
              </div>
            </article>
          ))}
        </div>
      )}
    </div>
  );
}
