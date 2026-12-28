// First-run wizard dismissal flag.
//
// The wizard's own completed/skipped state lives in the browser (a session
// preference), not in a server record: the server only reports objective
// readiness. A broken or unavailable localStorage still lets the in-memory
// session proceed; the flag is best-effort, never a hard block.

const STORAGE_KEY = 'h-agent.wizard-dismissed';

/** Whether the wizard was completed or skipped on this machine before. */
export function readWizardDismissed(): boolean {
  try {
    return globalThis.localStorage?.getItem(STORAGE_KEY) === '1';
  } catch {
    return false;
  }
}

/** Mark the wizard completed or skipped so it does not reappear after refresh. */
export function markWizardDismissed(): void {
  try {
    globalThis.localStorage?.setItem(STORAGE_KEY, '1');
  } catch {
    // Private mode or quota: keep this session's choice in memory only.
  }
}
