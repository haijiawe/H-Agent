// Minimal Schemastery-compatible config schema used when a DSH plugin exports
// `Config = Schema.object({...})`. It computes defaults and leaves unknown or
// dynamic config values alone; it is not meant as a general validation library.
function clone(value) {
  if (Array.isArray(value)) return value.map(clone);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value)) out[key] = clone(value[key]);
    return out;
  }
  return value;
}

function schema(kind, meta) {
  const state = Object.assign(
    {
      kind,
      properties: {},
      items: null,
      list: [],
      hasDefault: false,
      defaultValue: undefined,
      required: false,
    },
    meta || {},
  );
  const fn = function (value) {
    return coerce(state, value);
  };
  Object.defineProperty(fn, '__dshSchema', { value: state, enumerable: false });
  fn.default = (value) => {
    state.hasDefault = true;
    state.defaultValue = value;
    return fn;
  };
  for (const method of [
    'description',
    'role',
    'hidden',
    'deprecated',
    'experimental',
    'volatile',
    'comment',
    'pattern',
    'min',
    'max',
    'step',
  ]) {
    fn[method] = () => fn;
  }
  // `Function#length` is a non-writable own property, so expose Schemastery's
  // `.length(...)` chain method through defineProperty instead.
  Object.defineProperty(fn, 'length', {
    value: () => fn,
    configurable: true,
    writable: false,
  });
  fn.required = (value = true) => {
    state.required = value !== false;
    return fn;
  };
  fn.toJSON = () => schemaToJson(state);
  return fn;
}

function coerce(state, value) {
  if (value === undefined || value === null) {
    if (state.hasDefault) return clone(state.defaultValue);
    if (state.kind === 'object') {
      const out = {};
      for (const key of Object.keys(state.properties)) {
        const child = state.properties[key];
        const resolved = typeof child === 'function' ? child(undefined) : undefined;
        if (resolved !== undefined) out[key] = resolved;
      }
      return out;
    }
    if (state.kind === 'array') return [];
    return undefined;
  }
  if (state.kind === 'object') {
    if (typeof value !== 'object' || Array.isArray(value)) return value;
    const out = Object.assign({}, value);
    for (const key of Object.keys(state.properties)) {
      const child = state.properties[key];
      if (typeof child === 'function' && Object.prototype.hasOwnProperty.call(out, key)) {
        out[key] = child(out[key]);
      } else if (typeof child === 'function' && !(key in out)) {
        const resolved = child(undefined);
        if (resolved !== undefined) out[key] = resolved;
      }
    }
    return out;
  }
  if (state.kind === 'array' && Array.isArray(value) && typeof state.items === 'function') {
    return value.map((item) => state.items(item));
  }
  if (state.kind === 'union') {
    for (const option of state.list) {
      if (typeof option !== 'function') continue;
      const descriptor = option.__dshSchema;
      if (!descriptor) continue;
      if (descriptor.kind === 'string' && typeof value === 'string') return value;
      if (descriptor.kind === 'number' && typeof value === 'number') return value;
      if (descriptor.kind === 'boolean' && typeof value === 'boolean') return value;
      if (descriptor.kind === 'array' && Array.isArray(value)) return option(value);
      if (descriptor.kind === 'object' && typeof value === 'object') return option(value);
    }
    return value;
  }
  return value;
}

function schemaToJson(value) {
  const state = value && value.__dshSchema ? value.__dshSchema : value;
  if (!state || typeof state !== 'object') return {};
  if (state.kind === 'object') {
    const properties = {};
    const required = [];
    for (const key of Object.keys(state.properties)) {
      const child = state.properties[key];
      properties[key] = schemaToJson(child);
      if (child && child.__dshSchema && child.__dshSchema.required) required.push(key);
    }
    const out = { type: 'object', properties };
    if (required.length > 0) out.required = required;
    return out;
  }
  if (state.kind === 'array') {
    return { type: 'array', items: state.items ? schemaToJson(state.items) : {} };
  }
  if (state.kind === 'any') return {};
  if (state.kind === 'const') return { const: state.defaultValue };
  return { type: state.kind || 'string' };
}

const Schema = function Schema(value) {
  return value;
};
Schema.object = (properties) => schema('object', { properties: properties || {} });
Schema.string = () => schema('string');
Schema.number = () => schema('number');
Schema.natural = () => schema('number');
Schema.percent = () => schema('number');
Schema.percentile = () => schema('number');
Schema.boolean = () => schema('boolean');
Schema.array = (items) => schema('array', { items: items || null });
Schema.dict = (inner) => schema('object', { properties: {}, dict: inner || null });
Schema.any = () => schema('any');
Schema.union = (list) => schema('union', { list: Array.isArray(list) ? list : [list] });
Schema.const = (value) => schema('const', { hasDefault: true, defaultValue: value });
Schema.from = (fn) => {
  if (typeof fn === 'function') return fn;
  return Schema.any();
};

export const object = Schema.object;
export const string = Schema.string;
export const number = Schema.number;
export const natural = Schema.natural;
export const boolean = Schema.boolean;
export const array = Schema.array;
export const any = Schema.any;
export const union = Schema.union;
export default Schema;