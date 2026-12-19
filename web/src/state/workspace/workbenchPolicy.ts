// The product exposes four built-in starting points: general, coding, the PTC
// preset (tools composed inside run_script), and creator (build modes, plugins
// and UI panels; files take effect on the next turn).
//
// The server may still carry older built-ins (chat, writing) for sessions that
// already run under them. They remain valid workbenches; they are simply not
// offered as new starting points. Keep that rule in one place so the new-session
// page, the settings catalog, and the preset picker cannot drift apart.
import type { WorkbenchInfo } from '../../api/core/types';

export const PRIMARY_BUILTIN_WORKBENCHES = ['general', 'coding', 'ptc', 'creator'] as const;

const PRIMARY_BUILTINS = new Set<string>(PRIMARY_BUILTIN_WORKBENCHES);

/** A custom pack stays visible; a built-in is visible only when it is primary. */
export function isPrimaryWorkbench(
  pack: Pick<WorkbenchInfo, 'slug' | 'builtin'>,
): boolean {
  return !pack.builtin || PRIMARY_BUILTINS.has(pack.slug);
}

/** Filter a catalog for surfaces that only offer new starting points. */
export function visibleWorkbenches<T extends Pick<WorkbenchInfo, 'slug' | 'builtin'>>(
  packs: readonly T[],
): T[] {
  return packs.filter(isPrimaryWorkbench);
}
