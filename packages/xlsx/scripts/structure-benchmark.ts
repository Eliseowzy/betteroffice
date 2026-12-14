// bun packages/xlsx/scripts/structure-benchmark.ts [rows=10000] [samples=20] [new-sample.xlsx]
// Requires the built XLSX package. Timings exclude fixture generation and verification.
import assert from 'node:assert/strict';
import { writeFileSync } from 'node:fs';
import { cpus } from 'node:os';
import JSZip from 'jszip';
import { initWasm, openWorkbook } from '../dist/index.js';
import { openStructureReplica } from '../dist/structure.js';

const rows = Number(process.argv[2] ?? 10000);
const samples = Number(process.argv[3] ?? 20);
assert(Number.isInteger(rows) && rows >= 5 && rows <= 1048574);
assert(Number.isInteger(samples) && samples > 0);
const w = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main';
const rel = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
const pkg = 'http://schemas.openxmlformats.org/package/2006';
const zip = new JSZip();
zip.file('[Content_Types].xml', `<Types xmlns="${pkg}/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>`);
function link(file: string, type: string, target: string) {
  zip.file(file, `<Relationships xmlns="${pkg}/relationships"><Relationship Id="rId1" Type="${rel}/${type}" Target="${target}"/></Relationships>`);
}
link('_rels/.rels', 'officeDocument', 'xl/workbook.xml');
link('xl/_rels/workbook.xml.rels', 'worksheet', 'worksheets/sheet1.xml');
zip.file('xl/workbook.xml', `<workbook xmlns="${w}" xmlns:r="${rel}"><sheets><sheet name="Sales" sheetId="1" r:id="rId1"/></sheets></workbook>`);
let body = '';
for (let i = 1; i <= rows; i++) {
  const formula = i % 10 === 0 ? `<c r="C${i}"><f>B${i}*2</f><v>${2*i}</v></c>` : '';
  body += `<row r="${i}"><c r="B${i}"><v>${i}</v></c>${formula}</row>`;
}
zip.file('xl/worksheets/sheet1.xml', `<worksheet xmlns="${w}"><sheetData>${body}</sheetData></worksheet>`);
const source = await zip.generateAsync({ type: 'uint8array', compression: 'DEFLATE' });
await initWasm(new Uint8Array(await Bun.file(import.meta.dir + '/../dist/generated/xlsx_wasm_bg.wasm').arrayBuffer()));
const remote = await openStructureReplica(source, 2n, 45000);
remote.edit(0, { Input: { at: { row: 4, col: 1 }, input: 'offline' } });
const delta = remote.updateSince();
remote.dispose();
const times = { open: [], insert: [], merge: [], save: [] } as Record<string, number[]>;
for (let n = -1; n < samples; n++) {
  let start = performance.now();
  function lap(stage: string) {
    const end = performance.now();
    if (n >= 0) times[stage]!.push(end - start);
    start = end;
  }
  const peer = await openStructureReplica(source, 1n, 45000);
  lap('open');
  try {
    peer.edit(0, { Insert: { axis: 'Row', at: 2, count: 2 } });
    lap('insert');
    peer.receive(delta);
    lap('merge');
    const bytes = peer.save();
    lap('save');
    const reopened = openWorkbook(bytes);
    try {
      assert.equal(reopened.cell(0, 6, 1).input, 'offline');
      if (rows >= 10) assert.equal(reopened.cell(0, 11, 2).input, '=B12*2');
      if (n === samples - 1 && process.argv[4]) writeFileSync(process.argv[4], bytes, { flag: 'wx' });
    } finally {
      reopened.dispose();
    }
  } finally {
    peer.dispose();
  }
}
function percentiles(values: number[]) {
  values.sort((a, b) => a - b);
  const p = (q: number) => Number(values[Math.ceil(q * values.length) - 1]!.toFixed(2));
  return { p50: p(.5), p95: p(.95) };
}
console.log(JSON.stringify({
  engine: 'wasm', cpu: cpus()[0]?.model, rows, samples,
  sourceBytes: source.length, updateBytes: delta.length,
  milliseconds: Object.fromEntries(Object.entries(times).map(([k, v]) => [k, percentiles(v)])),
}));
