// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 命令面板（搬自 Morrow 的 features/palette.tsx）。Morrow 那里是三组：
// 操作 / 对话 / 文件，每组自带行为。H 预览里只有两件真的能做：
//   * 会话：切到另一条会话（数据是 ModelShellModel.sessions，本地 hash 跳转）
//   * 命令：/plan 与 /help 两条界面命令（判定复用 state/composer/slash.ts 的 runSlash）
// 文件和主题切换没有对应能力，所以不列——列了就是点了没反应。
import { useEffect, useMemo, useRef, useState } from 'react';
import type { JSX } from 'react';
import type { NavSession } from '../shared/types';
import { t as ui } from '../../i18n';

export interface PalettePanel {
  id: string;
  label: string;
}

export interface MorrowPaletteProps {
  open: boolean;
  sessions: readonly NavSession[];
  activeSessionId: string | null;
  /** The host's five base panels; omitted by the standalone preview. */
  panels?: readonly PalettePanel[];
  onOpenPanel?: (id: string) => void;
  onClose: () => void;
  onOpenSession: (id: string) => void;
  /** 把一条 slash 命令填进输入区；不执行——执行是输入区自己的事。 */
  onInsertCommand: (text: string) => void;
}

interface Row {
  id: string;
  group: string;
  label: string;
  description: string;
  run: () => void;
}

const COMMANDS: ReadonlyArray<{ text: string; descriptionKey: string }> = [
  { text: '/plan', descriptionKey: 'morrow.palette.planDesc' },
  { text: '/help', descriptionKey: 'morrow.palette.helpDesc' },
];

export function MorrowPalette({
  open,
  sessions,
  activeSessionId,
  panels = [],
  onOpenPanel,
  onClose,
  onOpenSession,
  onInsertCommand,
}: MorrowPaletteProps): JSX.Element | null {
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    setQuery('');
    setActiveIndex(0);
    const timer = window.setTimeout(() => inputRef.current?.focus(), 0);
    return () => {
      window.clearTimeout(timer);
    };
  }, [open]);

  const rows = useMemo<Row[]>(() => {
    const needle = query.trim().toLowerCase();
    const commands: Row[] = COMMANDS.map((command) => ({
      id: command.text,
      group: ui('morrow.palette.group.commands'),
      label: command.text,
      description: ui(command.descriptionKey),
      run: () => {
        onInsertCommand(command.text);
        onClose();
      },
    }));
    const sessionRows: Row[] = sessions.map((session) => ({
      id: session.id,
      group: ui('morrow.palette.group.sessions'),
      label: session.title,
      description:
        session.id === activeSessionId ? ui('morrow.palette.currentSession') : '',
      run: () => {
        onOpenSession(session.id);
        onClose();
      },
    }));
    const panelRows: Row[] = onOpenPanel === undefined
      ? []
      : panels.map((panel) => ({
          id: `panel:${panel.id}`,
          group: ui('morrow.palette.group.panels'),
          label: panel.label,
          description: ui('morrow.palette.panelDesc'),
          run: () => {
            onOpenPanel(panel.id);
            onClose();
          },
        }));
    const all = [...commands, ...panelRows, ...sessionRows];
    if (needle === '') return all;
    return all.filter(
      (row) => row.label.toLowerCase().includes(needle) || row.description.toLowerCase().includes(needle),
    );
  }, [query, sessions, activeSessionId, panels, onOpenPanel, onInsertCommand, onClose, onOpenSession]);

  if (!open) return null;

  const clamped = Math.min(activeIndex, Math.max(0, rows.length - 1));
  let lastGroup = '';

  return (
    <div className="mo-palette-scrim" role="presentation" onClick={onClose}>
      <div
        className="mo-palette"
        role="dialog"
        aria-modal="true"
        aria-label={ui('morrow.palette.aria')}
        onClick={(event) => {
          event.stopPropagation();
        }}
      >
        <input
          ref={inputRef}
          className="mo-palette-input"
          type="text"
          value={query}
          placeholder={ui('morrow.palette.searchPlaceholder')}
          aria-label={ui('morrow.palette.searchAria')}
          onChange={(event) => {
            setQuery(event.target.value);
            setActiveIndex(0);
          }}
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.preventDefault();
              onClose();
              return;
            }
            if (event.key === 'ArrowDown') {
              event.preventDefault();
              setActiveIndex((was) => Math.min(was + 1, rows.length - 1));
              return;
            }
            if (event.key === 'ArrowUp') {
              event.preventDefault();
              setActiveIndex((was) => Math.max(was - 1, 0));
              return;
            }
            if (event.key === 'Enter') {
              event.preventDefault();
              rows[clamped]?.run();
            }
          }}
        />
        <div className="mo-palette-list" role="listbox" aria-label={ui('morrow.palette.resultsAria')}>
          {rows.length === 0 ? (
            <p className="mo-palette-empty">{ui('morrow.palette.empty')}</p>
          ) : (
            rows.map((row, index) => {
              const header = row.group === lastGroup ? null : (
                <p key={row.group} className="mo-palette-group">{row.group}</p>
              );
              lastGroup = row.group;
              return (
                <div key={row.id}>
                  {header}
                  <button
                    type="button"
                    role="option"
                    aria-selected={index === clamped}
                    className={'mo-palette-row' + (index === clamped ? ' is-active' : '')}
                    onMouseEnter={() => {
                      setActiveIndex(index);
                    }}
                    onClick={row.run}
                  >
                    <span className="mo-palette-label mo-truncate">{row.label}</span>
                    {row.description === '' ? null : (
                      <span className="mo-palette-desc mo-truncate">{row.description}</span>
                    )}
                  </button>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
