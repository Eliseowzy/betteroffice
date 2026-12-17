import { geometryMatchesDocument, type PeerlessViewSnapshot } from './viewStore';

const DEFAULT_CELL_INSET_PX = 108 / 15;

export function pictureWidth(view?: PeerlessViewSnapshot | null): number | undefined {
  if (!view || !geometryMatchesDocument(view)) return;
  const frame = view.geometry;
  const point = frame?.caret ?? frame?.selectionFocus ?? frame?.selectionRects.at(-1);
  if (!frame || !point) return;
  const page = frame.pages.find(({ bounds }) => point.y >= bounds.y && point.y < bounds.y + bounds.height);
  if (!page) return;
  const x = point.x - page.bounds.x;
  const column = page.displayPage?.columnBounds?.find(box => x >= box.x && x <= box.x + box.width);
  const bounds = column?.width ?? page.displayPage?.contentBounds?.width;
  const width = bounds && bounds > 0 ? bounds : undefined;
  const story = view.workerSelection?.focus.story;
  const cell = story && story !== 'body' && frame.objects?.objects.find(object =>
    object.kind === 'cell' && object.cell?.exact && object.story === story);
  const box = cell && cell.rects.find(rect => rect.pageIndex === page.page.pageIndex);
  const available = box && box.width > 0 ? Math.min(width ?? box.width, box.width - 2 * DEFAULT_CELL_INSET_PX) : width;
  if (available == null) return;
  const paragraph = view.editState?.toolbar?.paragraphProperties;
  const inset = Math.max(0, paragraph?.indentLeft ?? 0) + Math.max(0, paragraph?.indentRight ?? 0);
  return Math.max(1, available - inset / 15);
}
