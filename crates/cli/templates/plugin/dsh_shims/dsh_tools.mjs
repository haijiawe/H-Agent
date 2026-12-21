// Compatibility shim for @deepseek-ai/dsh-tools used by the out-of-process
// Cordis adapter. `defineTool` in DSH is a typed declaration helper; at
// runtime the adapter only needs the normalized definition object.
export function defineTool(first, second) {
  const definition =
    typeof first === 'string'
      ? Object.assign({}, second && typeof second === 'object' ? second : {}, { name: first })
      : first;
  if (!definition || typeof definition !== 'object' || Array.isArray(definition)) {
    throw new TypeError('defineTool expects a tool definition object');
  }
  if (typeof definition.name !== 'string' || definition.name.trim() === '') {
    throw new TypeError('defineTool requires a non-empty name');
  }
  if (typeof definition.execute !== 'function') {
    throw new TypeError(`defineTool(${definition.name}) requires an execute function`);
  }
  return definition;
}

export default { defineTool };