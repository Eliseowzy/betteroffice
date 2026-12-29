import type { DisplayList, DisplayPage, DisplayPrimitive, ShapePrimitive } from '../layout/render/displayList';
import type { DisplayListRect } from '../layout/render/displayListQueries';

function contents(page: DisplayPage): DisplayPrimitive[] {
  return [...page.primitives, ...page.header?.primitives ?? [], ...page.footer?.primitives ?? []];
}

export function boxFrame(page: DisplayPage, story: string) {
  const items = contents(page);
  const shape = items.find((p): p is ShapePrimitive => p.kind === 'shape' && p.textBodyProperties?.textStory === story);
  if (!shape) return null;
  const rotation = items.find(p => p.boxRange?.story === story)?.boxRange?.rotation ?? 0;
  return { shape, rotation };
}

export function turn(x: number, y: number, frame: NonNullable<ReturnType<typeof boxFrame>>, inverse = false) {
  const { shape, rotation } = frame;
  const angle = rotation * Math.PI / (inverse ? -180 : 180);
  const cx = shape.x + shape.w / 2, cy = shape.y + shape.h / 2;
  return { x: cx + (x - cx) * Math.cos(angle) - (y - cy) * Math.sin(angle),
    y: cy + (x - cx) * Math.sin(angle) + (y - cy) * Math.cos(angle) };
}

export function pageRect(list: DisplayList, story: string, rect: DisplayListRect): DisplayListRect {
  const page = list.pages[rect.pageIndex];
  const frame = page && boxFrame(page, story);
  if (!frame?.rotation) return rect;
  const a = frame.rotation * Math.PI / 180;
  const width = Math.abs(rect.width * Math.cos(a)) + Math.abs(rect.height * Math.sin(a));
  const height = Math.max(1, Math.abs(rect.height * Math.cos(a)) + Math.abs(rect.width * Math.sin(a)));
  const center = turn(rect.x + rect.width / 2, rect.y + rect.height / 2, frame);
  return { pageIndex: rect.pageIndex, x: center.x - width / 2, y: center.y - height / 2, width, height };
}

export function textBoxList(list: DisplayList, story: string, pageIndex?: number): DisplayList {
  return { ...list, pages: list.pages.map(page => {
    const primitives: DisplayPrimitive[] = [];
    if (pageIndex === undefined || page.pageIndex === pageIndex) for (const item of contents(page)) {
      const range = item.boxRange;
      if (range?.story !== story) continue;
      const primitive = { ...item, docStart: range.start ?? undefined, docEnd: range.end ?? undefined,
        fragmentDocStart: range.fragmentStart ?? undefined, fragmentDocEnd: range.fragmentEnd ?? undefined };
      if (range.origin && primitive.kind === 'text') {
        [primitive.x, primitive.baselineY] = range.origin;
        primitive.rotationDeg = undefined;
      }
      if (range.origin && primitive.kind === 'glyphRun' && primitive.glyphs.length) {
        const dx = range.origin[0] - primitive.glyphs[0]!.x;
        const dy = range.origin[1] - primitive.glyphs[0]!.y;
        primitive.glyphs = primitive.glyphs.map(g => ({ ...g, x: g.x + dx, y: g.y + dy }));
        primitive.rotationDeg = undefined;
      }
      primitives.push(primitive);
    }
    return { ...page, primitives, header: undefined, footer: undefined, noteAreas: undefined, positionSpan: undefined };
  }) };
}
