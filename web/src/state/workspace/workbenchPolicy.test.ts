import { describe, expect, it } from 'vitest';
import type { WorkbenchInfo } from '../../api/core/types';
import {
  PRIMARY_BUILTIN_WORKBENCHES,
  isPrimaryWorkbench,
  visibleWorkbenches,
} from './workbenchPolicy';

function pack(slug: string, builtin: boolean): WorkbenchInfo {
  return {
    slug,
    name: slug,
    description: '',
    emoji: '',
    dock: '',
    tabs: [],
    tools: [],
    deny: [],
    skills: [],
    experts: [],
    builtin,
    path: '',
  };
}

describe('workbenchPolicy', () => {
  it('keeps only the four primary built-ins and every custom pack', () => {
    const packs = [
      pack('general', true),
      pack('coding', true),
      pack('ptc', true),
      pack('creator', true),
      pack('chat', true),
      pack('writing', true),
      pack('my-pack', false),
    ];
    expect(visibleWorkbenches(packs).map((item) => item.slug)).toEqual([
      'general',
      'coding',
      'ptc',
      'creator',
      'my-pack',
    ]);
  });

  it('treats custom packs as visible regardless of their slug', () => {
    expect(isPrimaryWorkbench(pack('chat', false))).toBe(true);
    expect(isPrimaryWorkbench(pack('general', true))).toBe(true);
    expect(isPrimaryWorkbench(pack('chat', true))).toBe(false);
  });

  it('publishes the primary slugs as a closed set', () => {
    expect(PRIMARY_BUILTIN_WORKBENCHES).toEqual(['general', 'coding', 'ptc', 'creator']);
  });
});
