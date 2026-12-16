import { useMemo, useState } from 'react';
import type { JSX } from 'react';
import { t as ui } from '../../i18n';
import type { MorrowShellModel } from '../shared/types';

export interface HostManuscriptProps {
  model: MorrowShellModel;
}

function assistantSnippets(model: MorrowShellModel): string[] {
  return model.messages
    .filter((message): message is Extract<typeof message, { kind: 'assistant' }> => message.kind === 'assistant')
    .map((message) => message.text.trim())
    .filter((text) => text !== '')
    .slice(-6);
}

function changesMarkdown(model: MorrowShellModel): string[] {
  const turns = model.turnChanges ?? [];
  const latest = turns.length > 0 ? turns[turns.length - 1] : undefined;
  if (latest === undefined) return [];
  return latest.files.map((file) => `- \`${file.path}\` (+${file.added} -${file.removed})`);
}

/**
 * 会话手稿：把会话日志里已有的目标、计划、进展和改动整理成一份只读稿。
 * 不另存正文；复制按钮只复制当前折叠出来的 Markdown。
 */
export function HostManuscript({ model }: HostManuscriptProps): JSX.Element {
  const [copied, setCopied] = useState(false);
  const snippets = useMemo(() => assistantSnippets(model), [model.messages]);
  const planItems = model.planDetail?.items ?? [];
  const markdown = useMemo(() => {
    const lines: string[] = [`# ${model.title || '未命名会话'}`, ''];
    if (model.workspace !== '') lines.push(`工作区：${model.workspace}`, '');
    if (model.goal !== null) lines.push('## 目标', model.goal.text, '');
    if (planItems.length > 0) {
      lines.push('## 计划');
      for (const item of planItems) {
        lines.push(`- [${item.status === 'completed' ? 'x' : ' '}] ${item.text}`);
      }
      lines.push('');
    } else if (model.plan !== null) {
      lines.push('## 计划', `${model.plan.done}/${model.plan.total}`, '');
    }
    if (snippets.length > 0) {
      lines.push('## 进展');
      for (const snippet of snippets) lines.push(`- ${snippet.replace(/\s+/g, ' ')}`);
      lines.push('');
    }
    const changes = changesMarkdown(model);
    if (changes.length > 0) {
      lines.push('## 改动', ...changes, '');
    }
    return lines.join('\n');
  }, [model.title, model.workspace, model.goal, model.plan, model.planDetail, snippets, model.turnChanges]);

  const copy = async (): Promise<void> => {
    try {
      await navigator.clipboard.writeText(markdown);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      setCopied(false);
    }
  };

  return (
    <div className="mo-host-manuscript">
      <header className="mo-manuscript-head">
        <div>
          <b>会话手稿</b>
          <span className="mo-mono">{model.workspace || '默认工作区'}</span>
        </div>
        <button type="button" className="mo-manuscript-copy" onClick={() => void copy()}>
          {copied ? '已复制' : '复制 Markdown'}
        </button>
      </header>
      <div className="mo-manuscript-body">
        <p className="mo-manuscript-note">
          手稿由本会话的目标、计划与进展自动整理，不额外保存一份正文。
        </p>
        <section className="mo-manuscript-section">
          <h4>目标</h4>
          <p>{model.goal?.text || model.title || ui('morrow.sidebar.newSession')}</p>
        </section>
        <section className="mo-manuscript-section">
          <h4>计划</h4>
          {planItems.length > 0 ? (
            <ul className="mo-manuscript-list">
              {planItems.map((item) => (
                <li key={item.text} className={item.status === 'completed' ? 'is-done' : ''}>
                  <span className="mo-manuscript-check" aria-hidden="true" />
                  <span>{item.text}</span>
                </li>
              ))}
            </ul>
          ) : model.plan === null ? (
            <p className="mo-manuscript-empty">当前会话还没有计划。</p>
          ) : (
            <p className="mo-manuscript-progress">{model.plan.done}/{model.plan.total} 项已完成</p>
          )}
        </section>
        <section className="mo-manuscript-section">
          <h4>进展</h4>
          {snippets.length === 0 ? (
            <p className="mo-manuscript-empty">还没有助手回复。</p>
          ) : (
            <ul className="mo-manuscript-list">
              {snippets.map((snippet, index) => (
                <li key={index}>{snippet}</li>
              ))}
            </ul>
          )}
        </section>
        {changesMarkdown(model).length === 0 ? null : (
          <section className="mo-manuscript-section">
            <h4>改动</h4>
            <ul className="mo-manuscript-list">
              {changesMarkdown(model).map((line) => (
                <li key={line} className="mo-mono">{line.replace(/^- /, '')}</li>
              ))}
            </ul>
          </section>
        )}
      </div>
    </div>
  );
}