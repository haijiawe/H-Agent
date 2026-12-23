// Compatibility shim for @deepseek-ai/dsh-exec-host-ssh-config. H-Agent does
// not read DSH's SSH host configuration; the plugin entry loads cleanly and
// registers no remote execution hosts.
export function apply() {}
export default { apply };