// Developer examples section. SettingsPage supplies the SectionShell and its
// stable id; this file owns the nav, recipes, local state and test hooks.
// It is the page-level sample for a new settings panel.
import { useState } from 'react';
import { t as ui } from '../../i18n';
import { DeveloperNav } from './DeveloperNav';

const RECIPES = [
  {
    id: 'tool',
    title: 'settings.developer.tool.title',
    body: 'settings.developer.tool.body',
    path: 'crates/tool/examples/echo_tool.rs',
    command: 'cargo run -p agent-evolution-tool --example echo_tool',
  },
  {
    id: 'plugin',
    title: 'settings.developer.plugin.title',
    body: 'settings.developer.plugin.body',
    path: 'examples/plugins/hello/',
    command: "agent-evolution plugin call hello greet --args '{\"name\":\"world\"}'",
  },
  {
    id: 'page',
    title: 'settings.developer.page.title',
    body: 'settings.developer.page.body',
    path: 'web/src/components/settings/DeveloperSection.tsx',
    command: 'web/src/components/settings/SettingsPage.tsx',
  },
] as const;

export function DeveloperSection({
  onOpenSection,
}: {
  onOpenSection?: (section: 'skills' | 'mcp' | 'market' | 'developer') => void;
}) {
  const [runs, setRuns] = useState(0);
  return (
    <div className="settings-developer">
      <DeveloperNav active="developer" onOpen={onOpenSection} />
      <div className="settings-developer-recipes">
        {RECIPES.map((recipe) => (
          <article className="settings-developer-recipe" key={recipe.id} data-testid={`settings-recipe-${recipe.id}`}>
            <h3>{ui(recipe.title)}</h3>
            <p>{ui(recipe.body)}</p>
            <code>{recipe.path}</code>
            <code>{recipe.command}</code>
          </article>
        ))}
      </div>
      <section className="settings-developer-live" aria-labelledby="settings-developer-live-title">
        <div>
          <h3 id="settings-developer-live-title">{ui('settings.developer.live.title')}</h3>
          <p>{ui('settings.developer.live.body')}</p>
        </div>
        <button type="button" onClick={() => setRuns((value) => value + 1)}>
          {ui('settings.developer.live.action')}
        </button>
        <output aria-live="polite">
          {ui('settings.developer.live.count').replace('{count}', String(runs))}
        </output>
      </section>
    </div>
  );
}
