// Compatibility shim for @deepseek-ai/dsh-exec-host. H-Agent exposes only its
// local machine as an execution host; the runtime supplies the local `execHosts`
// registry directly, so this plugin entry is a no-op.
export class ExecHostRegistry {
  constructor(ctx) {
    this.ctx = ctx;
  }

  list() {
    return [];
  }
}

export function apply() {}
export default { apply, ExecHostRegistry };