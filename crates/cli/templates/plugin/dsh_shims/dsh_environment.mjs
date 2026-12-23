// Compatibility shim for @deepseek-ai/dsh-environment. H-Agent exposes only
// its local machine as an execution environment; the runtime supplies the
// local `environments` registry directly, so this plugin entry is a no-op.
export class EnvironmentRegistry {
  constructor(ctx) {
    this.ctx = ctx;
  }

  list() {
    return [];
  }
}

export function apply() {}
export default { apply, EnvironmentRegistry };