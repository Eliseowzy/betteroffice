import assert from 'node:assert/strict';
import { openStructureReplica } from '../src/structure';
import { initWasm, openWorkbook } from '../src/wasm/loader';

const base = import.meta.dir + '/..';
const read = async (path: string) => new Uint8Array(await Bun.file(path).arrayBuffer());
await initWasm(await read(base + '/src/wasm/generated/xlsx_wasm_bg.wasm'));
const source = await read(base + '/test-fixtures/sample.xlsx');
const peer = await openStructureReplica(source, 9007199254740993n);
try {
  peer.edit(0, { Input: { at: { row: 4, col: 1 }, input: 'Offline' } });
  peer.edit(0, { Insert: { axis: 'Column', at: 0, count: 2 } });
  peer.edit(0, { AddSheet: { name: 'Forecast' } });
  peer.edit(0, { Input: { at: { row: 0, col: 0 }, input: 'Forecast value' } });
  peer.edit(0, { MoveSheet: { to: 1 } });
  const native = await read('native');
  peer.receive(native);
  peer.receive(native);
  assert.equal(peer.conflictsJson(), '[]');
  await Bun.write('delta', peer.updateSince(await read('native-vector')));
  await Bun.write('wasm.xlsx', peer.save());
  const book = openWorkbook(await read('wasm.xlsx'));
  try {
    assert.equal(book.cell(1, 0, 0).input, 'Forecast value');
    assert.equal(book.cell(0, 6, 3).input, 'Offline');
    assert.equal(book.cell(0, 6, 4).input, '=D7');
  } finally {
    book.dispose();
  }
} finally {
  peer.dispose();
}
