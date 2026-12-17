import { expect, test } from 'bun:test';
import type { PeerlessViewSnapshot } from './viewStore';
import { pictureWidth } from './pictureWidth';

function view(story: string, coversThroughSeq = 34) {
  return {
    throughSeq: 34, workerSelection: { focus: { story } },
    geometry: {
      coversThroughSeq, caret: { x: 405, y: 920 },
      pages: [{ page: { pageIndex: 2 }, bounds: { x: 92, y: 900, height: 850 }, displayPage: {
        contentBounds: { x: 20, width: 600 },
        columnBounds: [{ x: 20, width: 210 }, { x: 270, width: 350 }],
      } }],
      objects: { objects: [{ kind: 'cell', story: 'body:t0:r0c0', cell: { exact: true }, rects: [
        { pageIndex: 1, width: 150 }, { pageIndex: 2, width: 90 },
      ] }] },
    },
  } as unknown as PeerlessViewSnapshot;
}

test('pictures fit the selection column or the exact cell, independent of zoom', () => {
  expect(pictureWidth(view('body'))).toBe(350);
  expect(pictureWidth(view('body:t0:r0c0'))).toBeCloseTo(75.6);
  expect(pictureWidth(view('body:t0:r0c1'))).toBe(350);
  expect(pictureWidth(view('body', 1))).toBeUndefined();
  expect(pictureWidth(null)).toBeUndefined();
});

test('paragraph left and right indents reduce available picture width', () => {
  const state = view('body');
  state.editState = { toolbar: { paragraphProperties: { indentLeft: 360, indentRight: 180 } } } as PeerlessViewSnapshot['editState'];
  expect(pictureWidth(state)).toBe(314);
});
