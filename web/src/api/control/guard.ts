// One session's read-only guard posture: automatic review state, external
// hook discovery, and which terminal modes the host offers.

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function flag(value: unknown): boolean {
  return typeof value === 'boolean' ? value : false;
}

function number(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

export interface GuardAutoReview {
  active: boolean;
  mode: string;
  processCap: string;
  sandbox: string;
}

export interface GuardExternalHook {
  event: string;
  command: string;
  matcher?: string;
  timeoutSec: number;
  active: boolean;
}

export interface GuardExternalHooks {
  files: string[];
  hooks: GuardExternalHook[];
  notes: string[];
}

export interface GuardTerminal {
  command: boolean;
  interactive: boolean;
}

export interface SessionGuardReport {
  sessionId: string;
  autoReview: GuardAutoReview;
  externalHooks: GuardExternalHooks;
  terminal: GuardTerminal;
}

export function parseGuardReport(value: unknown): SessionGuardReport {
  const body = asRecord(value) ?? {};
  const auto = asRecord(body.autoReview) ?? {};
  const hooks = asRecord(body.externalHooks) ?? {};
  const terminal = asRecord(body.terminal) ?? {};
  const rawHooks = Array.isArray(hooks.hooks) ? hooks.hooks : [];
  const rawFiles = Array.isArray(hooks.files) ? hooks.files : [];
  const rawNotes = Array.isArray(hooks.notes) ? hooks.notes : [];
  return {
    sessionId: text(body.sessionId),
    autoReview: {
      active: flag(auto.active),
      mode: text(auto.mode),
      processCap: text(auto.processCap),
      sandbox: text(auto.sandbox),
    },
    externalHooks: {
      files: rawFiles.filter((item): item is string => typeof item === 'string'),
      hooks: rawHooks
        .map((raw) => {
          const row = asRecord(raw);
          if (row === null) return null;
          const event = text(row.event);
          const command = text(row.command);
          if (event === '' || command === '') return null;
          return {
            event,
            command,
            ...(typeof row.matcher === 'string' && row.matcher !== ''
              ? { matcher: row.matcher }
              : {}),
            timeoutSec: number(row.timeoutSec, 600),
            active: flag(row.active),
          };
        })
        .filter((row): row is GuardExternalHook => row !== null),
      notes: rawNotes.filter((item): item is string => typeof item === 'string'),
    },
    terminal: {
      command: flag(terminal.command),
      interactive: flag(terminal.interactive),
    },
  };
}