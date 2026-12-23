// Compatibility shim for @deepseek-ai/dsh-environment-ssh-config. H-Agent does
// not read DSH's SSH host configuration; the plugin entry loads cleanly and
// registers no remote environments.
export function apply() {}
export default { apply };