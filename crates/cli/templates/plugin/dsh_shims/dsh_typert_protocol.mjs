// Compatibility shim for @deepseek-ai/dsh-typert-protocol. The host-side
// client-UI modules only need the Remote decorator to be inert at load time
// and TypertRemoteService to register itself on the Cordis context.
import { HarnessError } from '../dsh-error/index.mjs';

export class RemoteError extends HarnessError {
  constructor(code, message, details, options) {
    super(message, code, options);
    this.code = typeof code === 'string' ? code : '';
    this.details = details;
    this.name = 'RemoteError';
    this.isDSHRemoteError = true;
  }
}

export function remoteErrorOf(value) {
  return value && typeof value === 'object' && value.isDSHRemoteError === true && typeof value.code === 'string'
    ? value
    : undefined;
}

// Decorator used by compiled host services. JS decorators receive the method
// descriptor (or value) and a context object; registration is not needed when
// H-Agent exposes the service through the client adapter bridge.
export function Remote() {
  return undefined;
}

export function RemoteScope() {
  return undefined;
}

export class TypertRemoteService {
  constructor(ctx, serviceKey, options) {
    this.ctx = ctx;
    this.name = typeof serviceKey === 'string' && serviceKey !== '' ? serviceKey : this.constructor.name;
    this.typertRemote = {
      service: this.name,
      namespace: (options && options.namespace) || this.name,
      dispose: () => {},
    };
    if (ctx && typeof ctx.provide === 'function') {
      try {
        this._provideDispose = ctx.provide(this.name, this);
      } catch {
        this._provideDispose = undefined;
      }
    }
  }

  start() {}
  stop() {}
}

export function bindTypertRemote(service, name, options) {
  return {
    service: typeof name === 'string' && name !== '' ? name : service && service.name,
    namespace: (options && options.namespace) || (service && service.name),
    dispose: () => {},
  };
}

export function createTypertRemoteInfo(spec) {
  return {
    package: spec && spec.package,
    methods: (spec && spec.methods) || {},
    descriptors: [],
    dispose: () => {},
  };
}

export function isRemoteJsonValue() {
  return true;
}
export function isRemoteUplinkItem() {
  return false;
}
export function isTypertOwnedValue(value) {
  return !!(value && value[Symbol.for('dsh.typert.owned-value')] === true);
}
export function isTypertRemoteMethod() {
  return false;
}
export function isTypertRemoteSegment() {
  return false;
}
export function principalOf() {
  return undefined;
}
export function remoteMethods() {
  return [];
}
export const TYPERT_OWNED_VALUE = Symbol.for('dsh.typert.owned-value');
export function typertOwnedValue(value, release) {
  let active = true;
  return {
    [TYPERT_OWNED_VALUE]: true,
    value,
    [Symbol.dispose]() {
      if (!active) return;
      active = false;
      if (typeof release === 'function') release();
    },
  };
}

export default {
  Remote,
  RemoteError,
  RemoteScope,
  TypertRemoteService,
  bindTypertRemote,
  createTypertRemoteInfo,
  remoteErrorOf,
};