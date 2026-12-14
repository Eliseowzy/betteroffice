// @betteroffice/agents declaration mcp-agent.d.ts
// Regenerate: bun scripts/api-surface.ts --write agents
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { CallToolResult, Tool } from '@modelcontextprotocol/sdk/types.js';
export declare const requestKey = "betteroffice/requestId";
export declare function fingerprint(value: unknown): string;
interface AgentCall {
    name: string;
    arguments?: Record<string, unknown>;
}
interface AgentTurn {
    tools: readonly Tool[];
    last?: CallToolResult;
    warning?: string;
}
interface AgentResult {
    reason: 'done' | 'repeated-call' | 'repeated-read' | 'failures' | 'limit' | 'unknown-write';
    turns: number;
    last?: CallToolResult;
    recovery?: {
        requestId: string;
        outline?: CallToolResult;
        review?: CallToolResult;
    };
}
/** Runs one MCP tool per turn until the caller returns undefined or progress stops. */
export declare function runOfficeAgent(client: Client, next: (turn: AgentTurn) => Promise<AgentCall | undefined> | AgentCall | undefined, options?: {
    signal?: AbortSignal;
    maxTurns?: number;
}): Promise<AgentResult>;
export {};
