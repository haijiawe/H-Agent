// Compatibility shim for @deepseek-ai/dsh-tool-exec-host. The runtime provides
// the local `toolExecHosts` service (hosts/selectionOf/set); this module keeps
// the exported class available for imports.
export class ToolExecHostService {
  constructor(ctx, options) {
    this.ctx = ctx;
    this.name = (options && options.name) || 'toolExecHosts';
  }

  hosts() {
    return [];
  }

  selectionOf() {
    return null;
  }
}

export function apply() {}
export default { apply, ToolExecHostService };