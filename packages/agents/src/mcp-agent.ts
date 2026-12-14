import { createHash, randomUUID } from 'node:crypto';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { CallToolResult, Tool } from '@modelcontextprotocol/sdk/types.js';

export const requestKey = 'betteroffice/requestId';

export function fingerprint(value: unknown) {
  const json = JSON.stringify(value, (_, item) => item && typeof item === 'object' && !Array.isArray(item)
    ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]]))
    : item);
  return createHash('sha256').update(json).digest('hex');
}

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
  recovery?: { requestId: string; outline?: CallToolResult; review?: CallToolResult };
}

async function interruptible<T>(work: Promise<T>, signal?: AbortSignal): Promise<T> {
  if (!signal) return work;
  signal.throwIfAborted();
  let abort: () => void;
  const cancelled = new Promise<never>((_, reject) => {
    abort = () => reject(signal.reason);
    signal.addEventListener('abort', abort, { once: true });
  });
  try { return await Promise.race([work, cancelled]); }
  finally { signal.removeEventListener('abort', abort!); }
}

/** Runs one MCP tool per turn until the caller returns undefined or progress stops. */
export async function runOfficeAgent(
  client: Client,
  next: (turn: AgentTurn) => Promise<AgentCall | undefined> | AgentCall | undefined,
  options: { signal?: AbortSignal; maxTurns?: number } = {},
): Promise<AgentResult> {
  const { signal, maxTurns = 64 } = options;
  if (!Number.isSafeInteger(maxTurns) || maxTurns < 1) throw new RangeError('maxTurns must be a positive integer.');
  signal?.throwIfAborted();
  const { tools } = await client.listTools(undefined, { signal });
  const byName = new Map(tools.map(tool => [tool.name, tool]));
  const call = async (input: AgentCall, requestId?: string) => {
    signal?.throwIfAborted();
    return await client.callTool({ ...input, ...(requestId && { _meta: { [requestKey]: requestId } }) }, undefined, { signal }) as CallToolResult;
  };
  let turns = 0, failures = 0, repeats = 0, reads = 0;
  let priorCall: string | undefined, priorRead: string | undefined;
  let last: CallToolResult | undefined;
  let successfulWrite: string | undefined;
  while (turns < maxTurns) {
    signal?.throwIfAborted();
    const warning = reads === 4 ? 'Four reads returned the same result. Change the query or finish.' : undefined;
    const input = await interruptible(Promise.resolve(next({ tools, last, warning })), signal);
    if (!input) return { reason: 'done', turns, last };
    const tool = byName.get(input.name);
    if (!tool) throw new Error(`Unknown Office tool: ${input.name}`);
    const read = tool.annotations?.readOnlyHint === true;
    const args = input.arguments ?? {};
    const write = read ? undefined : fingerprint([input.name, args]);
    if (write && write === successfulWrite) return { reason: 'repeated-call', turns, last };
    const requestId = read ? undefined : randomUUID();
    turns++;
    try {
      last = await call({ name: input.name, arguments: args }, requestId);
    } catch (error) {
      signal?.throwIfAborted();
      if (!requestId) throw error;
      const { document } = args;
      const inspect = async (name: string, extra = {}) => {
        if (typeof document !== 'string' || !byName.has(name)) return;
        try { return await call({ name, arguments: { document, ...extra } }); }
        catch { signal?.throwIfAborted(); return undefined; }
      };
      const outline = await inspect('office_outline', { limit: 1 });
      const review = await inspect('office_review', args.proposal ? { proposal: args.proposal } : {});
      return { reason: 'unknown-write', turns, recovery: { requestId, outline, review } };
    }
    successfulWrite = last.isError ? undefined : write;
    failures = last.isError ? failures + 1 : 0;
    if (failures >= 8) return { reason: 'failures', turns, last };
    const data = last.structuredContent;
    const value = input.name === 'office_grep' && Array.isArray(data?.matches)
      ? { ...data, matches: data.matches.map(({ match: _, ...hit }) => hit) } : data;
    const output = fingerprint([args.document, last._meta?.['betteroffice/version'], value,
      value ? last.content.filter(block => block.type !== 'text') : last.content]);
    const current = fingerprint([input.name, args, output]);
    repeats = current === priorCall ? repeats + 1 : 1;
    priorCall = current;
    if (repeats >= 3) return { reason: 'repeated-call', turns, last };
    reads = read && !last.isError ? (output === priorRead ? reads + 1 : 1) : 0;
    priorRead = reads ? output : undefined;
    if (reads >= 12) return { reason: 'repeated-read', turns, last };
  }
  return { reason: 'limit', turns, last };
}
