// Cross-panel developer navigation.
//
// Skills, MCP and plugins are three parts of the same extension surface, but
// they live in separate settings sections. This row keeps the jump between
// them one click, without turning the panels into a nested menu.
import { t as ui } from '../../i18n';

export type DeveloperSection = 'skills' | 'mcp' | 'market' | 'developer';

const ITEMS: readonly { id: DeveloperSection; label: string; glyph: string }[] = [
  { id: 'skills', label: 'cap.develop.skills', glyph: '⌘' },
  { id: 'mcp', label: 'cap.develop.mcp', glyph: '⇄' },
  { id: 'market', label: 'cap.develop.market', glyph: '▣' },
  { id: 'developer', label: 'cap.develop.guide', glyph: '⌁' },
];

export function DeveloperNav({
  active,
  onOpen,
  hidden = false,
}: {
  active: DeveloperSection;
  onOpen?: (section: DeveloperSection) => void;
  /** Embedders that already live inside the capabilities section hide the jump row. */
  hidden?: boolean;
}) {
  if (hidden) return null;
  return (
    <nav className="settings-developer-nav" aria-label={ui('cap.develop.nav')} data-testid="settings-developer-nav">
      <span className="settings-developer-nav-label">{ui('cap.develop.nav')}</span>
      {ITEMS.map((item) => (
        <button
          key={item.id}
          type="button"
          className={item.id === active ? 'settings-developer-nav-item is-active' : 'settings-developer-nav-item'}
          data-testid={`settings-developer-${item.id}`}
          onClick={() => onOpen?.(item.id)}
          disabled={item.id === active || onOpen === undefined}
        >
          <span aria-hidden="true">{item.glyph}</span>
          {ui(item.label)}
        </button>
      ))}
    </nav>
  );
}
