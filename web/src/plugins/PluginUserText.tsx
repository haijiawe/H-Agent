// 用户正文的统一插件接管点：经典对话（chatSeats）与 Morrow 对话流共用。
// 没有原生插件贡献时保持默认纯文本；有贡献时由 order 最小的第一个贡献接管整段正文。
import type { ReactElement } from 'react';
import { PluginSlot, usePluginContributions } from './runtime';

export interface PluginUserTextProps {
  text: string;
  facts?: Record<string, unknown>;
  className?: string;
}

export function PluginUserText({ text, facts, className }: PluginUserTextProps): ReactElement {
  const contributions = usePluginContributions('conversation.user.text');
  const first = contributions[0];
  if (first === undefined) return <p className={className}>{text}</p>;
  return (
    <div className={className} data-plugin-slot-host="conversation.user.text">
      <PluginSlot
        name="conversation.user.text"
        props={{ text, facts: facts ?? {} }}
        only={{ plugin: first.plugin, id: first.id }}
      />
    </div>
  );
}