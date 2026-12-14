import { initWasm, openWorkbook } from "../src/wasm/loader";
import assert from "node:assert/strict";
const base = import.meta.dir + "/../";
await initWasm(
  new Uint8Array(
    await Bun.file(base + "src/wasm/generated/xlsx_wasm_bg.wasm").arrayBuffer()
  )
);
const next = process.env.NEXT === "1";
const peer = openWorkbook(
  new Uint8Array(
    await Bun.file(
      next ? "next.xlsx" : base + "test-fixtures/sample.xlsx"
    ).arrayBuffer()
  ),
  { collaborative: true, clientId: 17 }
);
if (next) assert.equal(peer.cell(0, 3, 1).input, "FromWasm");
peer.editCell(0, next ? 3 : 2, 1, next ? "After" : "FromWasm");
await Bun.write(
  "update",
  peer.encodeStateAsUpdate(
    new Uint8Array(await Bun.file("vector").arrayBuffer())
  )
);
peer.dispose();
