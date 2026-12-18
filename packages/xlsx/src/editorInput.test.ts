import { expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { initWasm } from './wasm/loader';
import { parseEditorInput } from './structure';

test('command input uses native identifier, formula and decimal rules', async () => {
  await initWasm(await readFile(new URL('./wasm/generated/xlsx_wasm_bg.wasm', import.meta.url)));
  expect(await parseEditorInput('0012')).toEqual({ text: '0012' });
  expect(await parseEditorInput('1234567890123456')).toEqual({ text: '1234567890123456' });
  expect(await parseEditorInput("'=A1")).toEqual({ text: '=A1' });
  expect(await parseEditorInput('=B2')).toEqual({ formula: '=B2' });
  expect(await parseEditorInput('-2.5')).toEqual({ number: -2.5 });
});
