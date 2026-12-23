// Compatibility shim for @deepseek-ai/dsh-tool-environment. The runtime
// provides the local `toolEnvironments` service (hosts/selectionOf/set); this
// module keeps the exported class available for imports.
export class ToolEnvironmentService {
  constructor(ctx, options) {
    this.ctx = ctx;
    this.name = (options && options.name) || 'toolEnvironments';
  }

  hosts() {
    return [];
  }

  selectionOf() {
    return null;
  }
}

export function apply() {}
export default { apply, ToolEnvironmentService };