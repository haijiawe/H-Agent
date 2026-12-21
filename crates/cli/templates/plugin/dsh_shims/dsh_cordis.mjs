// Compatibility shim for @deepseek-ai/cordis. The adapter implements the
// context API surface (tools, on, effect, guard, ...) itself; these exports
// only satisfy value imports used by plugin modules.
export class Service {
  constructor(ctx, name) {
    this.ctx = ctx;
    this.name = typeof name === 'string' && name !== '' ? name : this.constructor.name;
  }

  start() {}
  stop() {}
}

export class Context {}

export default { Service, Context };