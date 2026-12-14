import { expect, test } from 'bun:test';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js';
import { openDocx } from '../src';
import { createOfficeMcpServer, runOfficeAgent } from '../src/mcp';
import { fixture } from './fixture';

async function editorTest(run: (host: {
  connect: (options?: Partial<Parameters<typeof createOfficeMcpServer>[0]>) => Promise<Client>;
  owner: Awaited<ReturnType<typeof openDocx>>;
  window: AbortController;
  root: string;
}) => Promise<void>) {
  const root = await mkdtemp(join(tmpdir(), 'mcp-editor-'));
  const owner = await openDocx(await fixture());
  const window = new AbortController();
  const clients: Client[] = [];
  async function connect(options = {}) {
    const server = await createOfficeMcpServer({ root, editors: [{ session: owner.session, name: 'Report.docx', signal: window.signal }], ...options });
    const client = new Client({ name: 'editor-test', version: '1' });
    clients.push(client);
    const [a, b] = InMemoryTransport.createLinkedPair();
    await server.connect(a);
    await client.connect(b);
    return client;
  }
  try { await run({ connect, owner, window, root }); }
  finally {
    window.abort();
    for (const client of clients) await client.close();
    owner.close();
    await rm(root, { recursive: true, force: true });
  }
}

async function call(client: Client, name: string, args = {}, token?: string) {
  const result = await client.callTool({ name, arguments: args, _meta: token ? { 'betteroffice/requestId': token } : undefined });
  return result.structuredContent as Record<string, any>;
}

async function handle(client: Client): Promise<string> {
  const [entry] = (await call(client, 'office_files')).open;
  expect(entry).toMatchObject({ name: 'Report.docx', editor: true, path: null, format: 'docx' });
  return entry.document;
}

test('clients share the live document but not handles, permissions or write receipts', () =>
  editorTest(async ({ connect, owner, root }) => {
    const a = await connect(), b = await connect({ readOnly: true });
    const document = await handle(a), other = await handle(b);
    expect(other).not.toBe(document);
    expect((await call(b, 'office_outline', { document })).code).toBe('UNKNOWN_DOCUMENT');
    expect((await call(b, 'docx_edit', { document: other })).code).toBe('UNKNOWN_TOOL');
    expect((await call(await connect({ formats: ['xlsx'] }), 'office_files')).open).toEqual([]);
    const { version, matches: [{ match }] } = await call(a, 'office_grep', { document, query: 'Executive' });
    const args = { document, author: 'Agent', edits: [{ match, newText: 'New' }] };
    const [one, two] = await Promise.all([call(a, 'office_propose', args, 'p'), call(a, 'office_propose', args, 'p')]);
    expect(one.id).toBeDefined();
    expect(two).toEqual(one);
    expect(owner.session.getProposals().proposals).toHaveLength(1);
    expect((await call(a, 'office_propose', { ...args, author: 'Other' }, 'p')).code).toBe('REQUEST_CONFLICT');
    const accept = { document, proposal: one.id };
    expect((await call(a, 'office_accept', accept, 'accept')).status).toBe('accepted');
    expect((await call(a, 'office_accept', accept, 'accept')).status).toBe('accepted');
    expect((await call(b, 'office_grep', { document: other, query: 'New summary' })).matches).toHaveLength(1);
    expect((await call(a, 'docx_edit', { document, version, edits: [{ op: 'delete_paragraph', paragraph: 'p1' }] })).code).toBe('STALE_VERSION');
    const file = { document, path: 'result.docx' };
    expect((await call(a, 'office_export', file, 'export')).bytes).toBeGreaterThan(0);
    expect((await call(a, 'office_export', file)).code).toBe('EEXIST');
    const saved = await openDocx(await readFile(join(root, file.path)));
    try { expect(saved.grep({ query: 'New summary' }).matches).toHaveLength(1); }
    finally { saved.close(); }
    await a.close();
    expect(owner.grep({ query: 'New summary' }).matches).toHaveLength(1);
    expect(await handle(b)).toBe(other);
  }));

test('a late render cannot outlive its editor', () =>
  editorTest(async ({ connect, window }) => {
    let start!: () => void, finish!: () => void;
    const started = new Promise<void>(resolve => { start = resolve; });
    const gate = new Promise<void>(resolve => { finish = resolve; });
    const client = await connect({ renderer: async () => {
      start();
      await gate;
      return { png: new Uint8Array([42]), page: 1, pageCount: 1, width: 1, height: 1, warnings: [] };
    } });
    const document = await handle(client);
    const render = client.callTool({ name: 'office_render', arguments: { document } });
    await started;
    window.abort();
    finish();
    const result = await render;
    expect(result.isError).toBe(true);
    expect(result.structuredContent).toMatchObject({ code: 'UNKNOWN_DOCUMENT' });
    expect((await call(client, 'office_files')).open).toEqual([]);
  }));

test('agent detects repeated results, resets on editor changes and bounds tool failures', () =>
  editorTest(async ({ connect, owner }) => {
    const client = await connect();
    const document = await handle(client);
    const grep = { name: 'office_grep', arguments: { document, query: 'Executive' } };
    expect(await runOfficeAgent(client, () => grep)).toMatchObject({ reason: 'repeated-call', turns: 3 });
    let count = 0;
    const warnings: number[] = [];
    const reads = await runOfficeAgent(client, async ({ warning }) => {
      if (warning) warnings.push(count);
      if (count === 2) {
        const { version, matches: [{ match }] } = owner.grep({ query: 'Executive' });
        await owner.edit({ version, edits: [{ op: 'format_text', match, bold: true }] });
      }
      return { name: 'office_grep', arguments: { document, query: `missing${count++}` } };
    });
    expect(warnings).toEqual([6]);
    expect(reads).toMatchObject({ reason: 'repeated-read', turns: 14 });
    expect(await runOfficeAgent(client, () => ({ name: 'office_outline', arguments: { document: String(count++) } })))
      .toMatchObject({ reason: 'failures', turns: 8 });
  }));

test('agent can cancel while a renderer is still running', () =>
  editorTest(async ({ connect }) => {
    const controller = new AbortController();
    let finish!: () => void;
    const gate = new Promise<void>(resolve => { finish = resolve; });
    const client = await connect({ renderer: async () => {
      controller.abort(new Error('stop now'));
      await gate;
      return { png: new Uint8Array(), page: 1, pageCount: 1, width: 1, height: 1, warnings: [] };
    } });
    const document = await handle(client);
    try {
      await expect(runOfficeAgent(client, () => ({ name: 'office_render', arguments: { document } }), controller))
        .rejects.toThrow('stop now');
    } finally { finish(); }
    expect(await handle(client)).toBe(document);
  }));

test('lost write responses cause inspection without another write', () =>
  editorTest(async ({ connect, owner }) => {
    const client = await connect();
    const document = await handle(client);
    const { matches: [{ match }] } = await call(client, 'office_grep', { document, query: 'Executive' });
    const submit = client.callTool.bind(client);
    let writes = 0;
    client.callTool = async (...args) => {
      const response = await submit(...args);
      if (args[0].name === 'office_propose') { writes++; throw new Error('response lost'); }
      return response;
    };
    const args = { document, author: 'Agent', edits: [{ match, newText: 'New' }] };
    const result = await runOfficeAgent(client, () => ({ name: 'office_propose', arguments: args }));
    expect(result.reason).toBe('unknown-write');
    expect(writes).toBe(1);
    expect(result.recovery?.outline?.structuredContent?.version).toBeDefined();
    expect(result.recovery?.review?.structuredContent?.proposals).toHaveLength(1);
    const retry = await submit({ name: 'office_propose', arguments: args, _meta: { 'betteroffice/requestId': result.recovery!.requestId } });
    expect(retry.structuredContent).toMatchObject({ id: expect.any(String) });
    expect(owner.session.getProposals().proposals).toHaveLength(1);
  }));

test('agent stops before duplicating a successful write and refuses stale proposals', () =>
  editorTest(async ({ connect, owner }) => {
    const client = await connect();
    const document = await handle(client);
    const grep = async (query: string) => (await call(client, 'office_grep', { document, query })).matches[0].match;
    const first = await grep('Executive'), second = await grep('Executive summary');
    const propose = (match: string, newText: string) => ({ document, author: 'Agent', edits: [{ match, newText }] });
    const result = await runOfficeAgent(client, () => ({ name: 'office_propose', arguments: propose(first, 'Quarterly report') }));
    expect(result).toMatchObject({ reason: 'repeated-call', turns: 1 });
    expect(owner.session.getProposals().proposals).toHaveLength(1);
    const later = await call(client, 'office_propose', propose(second, 'Executive summary proposed'));
    const accept = (proposal: unknown) => call(client, 'office_accept', { document, proposal });
    expect((await accept(result.last?.structuredContent?.id)).status).toBe('accepted');
    const state = owner.session.encodeState();
    expect((await accept(later.id)).code).toBe('STALE_TARGET');
    expect(owner.session.encodeState()).toEqual(state);
  }));
