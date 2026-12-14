import { beforeAll, expect, test } from 'bun:test';
import { createTestWorkbookSession, loadWorkbookSessionFixtures } from '../session/testHelpers';
import { openWorkbook } from '../wasm/loader';
import { drainForRestructure } from './index';

async function edit(peer: Awaited<ReturnType<typeof createTestWorkbookSession>>, input: string) {
  const ticket = peer.editSession!.submit('editCell', { payload: { args: [0, 2, 1, input] } });
  expect((await ticket.ack).status).toBe('applied');
}

let bytes: Uint8Array;
beforeAll(async () => { bytes = (await loadWorkbookSessionFixtures()).fixture; });

test('drain a worker replica, then reopen the host baseline after an insert', async () => {
  const peer = await createTestWorkbookSession(bytes, undefined, { collaborative: true, clientId: 2 });
  const host = openWorkbook(bytes, { collaborative: true, clientId: 1 });
  try {
    await edit(peer, '500');
    const guard = await drainForRestructure(peer.replica!.async, 'epoch1', host.encodeStateVector(),
      async (epoch, update) => {
        expect(epoch).toBe('epoch1');
        host.applyUpdate(update);
      });
    const stage = openWorkbook(host.save());
    try {
      stage.applyOps([{ type: 'insertRows', sheet: 0, at: 1, count: 1 }]);
      const next = await createTestWorkbookSession(stage.save(), undefined, { collaborative: true, clientId: 2 });
      try {
        guard.assertReady();
        expect((await next.call.cellInputs(0, 'B4')).cells[0][0].input).toBe('500');
        await edit(peer, 'late');
        expect(() => guard.assertReady()).toThrow('Replica changed');
      } finally { await next.dispose(); }
    } finally { guard.dispose(); stage.dispose(); }
  } finally { host.dispose(); await peer.dispose(); }
});

test('a refused drain leaves the worker and local draft intact', async () => {
  const peer = await createTestWorkbookSession(bytes, undefined, { collaborative: true, clientId: 2 });
  try {
    await edit(peer, 'draft');
    await expect(drainForRestructure(peer.replica!.async, 'old', Uint8Array.of(0),
      async () => { throw new Error('stale epoch'); })).rejects.toThrow('stale epoch');
    expect((await peer.call.cellInputs(0, 'B3')).cells[0][0].input).toBe('draft');
  } finally { await peer.dispose(); }
});

test('an edit during host acknowledgement invalidates the drain', async () => {
  const peer = await createTestWorkbookSession(bytes, undefined, { collaborative: true, clientId: 2 });
  try {
    await expect(drainForRestructure(peer.replica!.async, 'room', Uint8Array.of(0),
      async () => { await edit(peer, 'concurrent'); })).rejects.toThrow('Replica changed');
    expect((await peer.call.cellInputs(0, 'B3')).cells[0][0].input).toBe('concurrent');
  } finally { await peer.dispose(); }
});
