import { t as tx } from '../../i18n';
import type { PluginInfo } from '../../api/core/protocol';
// Slash commands typed into the composer.
//
// They are commands *of the surface*, not messages: a recognised command never
// reaches the server, because none of them is something the model should read as
// an instruction. Keeping the parsing here (and not in an effect) is what makes
// the rule testable without a DOM: the composer only applies the answer.
//
// A line that begins with `/` but is not a command is refused rather than sent:
// a typo that silently becomes a message the model must interpret is worse than
// a sentence saying which commands exist. A message that really has to start
// with a slash can be written with a leading space (see LITERAL_PREFIX_HINT).

export type SlashCommand = 'plan' | 'help';

export interface SlashOutcome {
  /** True when the text was a command and must not be sent as a message. */
  handled: boolean;
  /** The recognized command, when the surface should record it. */
  command?: SlashCommand;
  /** The plan flag after the command, when the command changes it. */
  plan?: boolean;
  /** One sentence for the user, shown in the composer strip. */
  message?: string;
}

export function slashHelp(): string {
  return tx('dyn.74b3916a79');
}

function literalPrefixHint(): string {
  return tx('dyn.f909da644b');
}

export function runSlash(text: string, plan: boolean): SlashOutcome {
  // Leading whitespace is the escape hatch, so the test is on the raw text.
  if (!text.startsWith('/')) return { handled: false };
  const word = text.trim().toLowerCase();
  const help = slashHelp();
  if (word === '/plan') {
    const next = !plan;
    return {
      handled: true,
      command: 'plan',
      plan: next,
      message: next ? tx("dyn.18d8b1a3f7") : tx("dyn.a79998f4e9"),
    };
  }
  if (word === '/help') return { handled: true, command: 'help', message: help };
  return {
    handled: true,
    message: tx("dyn.7623b6702b", { v1: text.trim(), v2: help, v3: literalPrefixHint() }),
  };
}


/** One external slash command surfaced by an installed plugin. */
export interface ExternalSlashCommand {
  /** Command name without the leading slash. */
  name: string;
  description: string;
  argumentHint?: string;
  /** Plugin id as listed by the host catalog. */
  plugin: string;
  /** Adapter tool that executes the command, e.g. `command_review`. */
  tool: string;
}

/** Flatten enabled plugin commands from the host catalog into slash entries. */
export function externalSlashCommands(plugins: readonly PluginInfo[]): ExternalSlashCommand[] {
  const rows: ExternalSlashCommand[] = [];
  for (const plugin of plugins) {
    if (!plugin.enabled) continue;
    for (const command of plugin.commands ?? []) {
      const name = command.name.trim().replace(/^\/+/, '');
      if (name === '' || rows.some((row) => row.name === name)) continue;
      rows.push({
        name,
        description: command.description ?? '',
        argumentHint: command.argumentHint,
        plugin: plugin.id,
        tool: command.tool,
      });
    }
  }
  return rows.sort((a, b) => a.name.localeCompare(b.name));
}

/** Draft inserted when an external command is picked; the user adds arguments. */
export function externalCommandDraft(command: ExternalSlashCommand): string {
  const hint = command.argumentHint ? ` (${command.argumentHint})` : '';
  return `运行外部命令 /${command.name}${hint}：调用插件工具 ${command.plugin}.${command.tool}，参数：`;
}
