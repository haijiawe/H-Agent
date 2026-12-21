// Type definitions for the H-Agent Node plugin SDK (`sdk.mjs`, protocol v1).

export declare const PROTOCOL_VERSION: 1;

export interface ToolResult {
  output: string;
  isError?: boolean;
}

export interface ToolContext {
  plugin: { name: string; version: string };
  tool: string;
}

export interface ToolDefinition<Args extends Record<string, unknown> = Record<string, unknown>> {
  name: string;
  description?: string;
  /** JSON Schema over the tool's `arguments` object. */
  schema?: Record<string, unknown>;
  handler: (args: Args, context: ToolContext) => ToolResult | string | Promise<ToolResult | string>;
}

export interface PluginDefinition {
  name: string;
  version?: string;
  tools?: readonly ToolDefinition<any>[];
}

export interface ProtocolAction {
  frame: Record<string, unknown> | null;
  exit: boolean;
}

export interface DefinedPlugin {
  name: string;
  version: string;
  tools: Array<{ name: string; description: string; schema: unknown }>;
  handleMessage(message: Record<string, unknown>): Promise<ProtocolAction>;
}

export declare function definePlugin(definition: PluginDefinition): DefinedPlugin;
export declare function startPlugin(definition: PluginDefinition): DefinedPlugin;