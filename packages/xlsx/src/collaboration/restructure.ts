import type { AsyncCollaborationReplica } from './asyncReplica';

/** Pause local input first. Resolve acknowledge only after the host accepts the update. */
export async function drainForRestructure(
  replica: AsyncCollaborationReplica,
  epoch: string,
  hostVector: Uint8Array,
  acknowledge: (epoch: string, update: Uint8Array) => Promise<void>,
): Promise<{ assertReady(): void; dispose(): void }> {
  let ready = true;
  const off = replica.onUpdate((_, origin) => {
    if (origin === 'local') ready = false;
  });
  const assertReady = () => {
    if (!ready) throw new Error('Replica changed during restructuring; keep the current session');
  };
  try {
    const update = await replica.encodeStateAsUpdate(hostVector);
    assertReady();
    await acknowledge(epoch, update);
    assertReady();
    return {
      assertReady,
      dispose() { ready = false; off(); },
    };
  } catch (error) {
    off();
    throw error;
  }
}
