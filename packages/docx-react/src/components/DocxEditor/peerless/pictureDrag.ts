import type { DocxSelectionPointIntent } from '@betteroffice/docx/yrs';
import type { PeerlessPropertyIntent } from './inputEvents';
import type { PeerlessFrameGeometry } from './viewStore';

const EMU_PER_PX = 9525;
export const PICTURE_DRAG_SLOP_PX = 3;

type Drawing = NonNullable<PeerlessFrameGeometry['objects']>['objects'][number];
export type ShapeGuideHandle = NonNullable<Drawing['handles']>[number];

export interface PictureDragTarget {
  shape?: Drawing;
  handle: string;
  version: string;
  pageIndex: number;
  floating?: boolean;
  rotation?: number;
  rect: { x: number; y: number; width: number; height: number };
}

export interface PictureDrag {
  target: PictureDragTarget;
  startX: number;
  startY: number;
  dx: number;
  dy: number;
  dragging: boolean;
}

/** The floating picture under a page-local point, from a frame whose object geometry matches its layout. Text over a behind-text picture keeps the press. */
export function floatingPictureAt(geometry: PeerlessFrameGeometry, pageIndex: number, x: number, y: number): PictureDragTarget | null {
  const target = pictureAt(geometry, pageIndex, x, y, true);
  if (!target) return null;
  const { noChangeAspect: _lock, floating: _floating, rotation: _rotation, ...drag } = target;
  return drag;
}

export function inlinePictureAt(geometry: PeerlessFrameGeometry, pageIndex: number, x: number, y: number): PictureDragTarget | null {
  const target = pictureAt(geometry, pageIndex, x, y);
  return target && target.floating !== true ? { ...target, floating: false } : null;
}

export function pictureGeometryMatches(geometry: PeerlessFrameGeometry): boolean {
  const objects = geometry.objects;
  return !!objects && objects.version === geometry.documentVersion && objects.frameEpoch === geometry.frameEpoch &&
    objects.layoutRevision === geometry.layoutRevision;
}

export function selectedPicture(geometry: PeerlessFrameGeometry, handle: string): (PictureDragTarget & { noChangeAspect?: boolean }) | null {
  if (!pictureGeometryMatches(geometry)) return null;
  const object = geometry.objects!.objects.find(object => (object.kind === 'image' || object.kind === 'shape') && object.handle === handle);
  const rect = object?.nested !== true && object?.rects.length === 1 ? object.rects[0] : null;
  return rect && object ? { handle, version: geometry.objects!.version, pageIndex: rect.pageIndex,
    rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height }, noChangeAspect: object.noChangeAspect,
    floating: object.floating, rotation: object.rotation, ...(object.kind === 'shape' ? { shape: object } : {}) } : null;
}

/** The picture whose embed the worker selection covers exactly, whether a click or the keyboard selected it. */
export function pictureInSelection(geometry: PeerlessFrameGeometry): ReturnType<typeof selectedPicture> {
  if (!pictureGeometryMatches(geometry)) return null;
  const object = geometry.objects!.objects.find(object => (object.kind === 'image' || object.kind === 'shape') && object.selected === true);
  return object ? selectedPicture(geometry, object.handle) : null;
}

export function pictureAt(geometry: PeerlessFrameGeometry, pageIndex: number, x: number, y: number, floatingOnly = false): ReturnType<typeof selectedPicture> {
  if (!pictureGeometryMatches(geometry)) return null;
  const objects = geometry.objects!;
  const hit = (rect: { pageIndex: number; x: number; y: number; width: number; height: number }) =>
    rect.pageIndex === pageIndex && x >= rect.x && x <= rect.x + rect.width && y >= rect.y && y <= rect.y + rect.height;
  // A paragraph's selection rects include the full box of each picture anchored in it; those are not text.
  const pictureBox = (rect: { pageIndex: number; x: number; y: number; width: number; height: number }) =>
    objects.objects.some(object => (object.kind === 'image' || object.kind === 'shape') && object.rects.some(box => box.pageIndex === rect.pageIndex &&
      Math.abs(box.x - rect.x) < 0.5 && Math.abs(box.y - rect.y) < 0.5 &&
      Math.abs(box.width - rect.width) < 0.5 && Math.abs(box.height - rect.height) < 0.5));
  let object: (typeof objects.objects)[number] | undefined;
  let topOrder = -Infinity;
  for (const [index, candidate] of objects.objects.entries()) {
    if (candidate.kind !== 'image' && candidate.kind !== 'shape') continue;
    if (!candidate.rects.some(box => {
      if (candidate.kind !== 'shape' || !candidate.rotation) return hit(box);
      const local = rotateVector(x - box.x - box.width / 2, y - box.y - box.height / 2, -candidate.rotation);
      return pageIndex === box.pageIndex && Math.abs(local.x) <= box.width / 2 && Math.abs(local.y) <= box.height / 2;
    })) continue;
    const order = candidate.paintOrder ?? index;
    if (order >= topOrder) { object = candidate; topOrder = order; }
  }
  if (!object || (floatingOnly && object.floating !== true) || object.nested === true || object.rects.length !== 1) return null;
  if (object.behindText && objects.objects.some(other => other.kind === 'text' && other.rects.some(rect => hit(rect) && !pictureBox(rect)))) return null;
  return selectedPicture(geometry, object.handle);
}

export function rotateVector(x: number, y: number, degrees: number) {
  const a = degrees * Math.PI / 180;
  return { x: x * Math.cos(a) - y * Math.sin(a), y: x * Math.sin(a) + y * Math.cos(a) };
}

export function guidePosition(target: PictureDragTarget, guide: ShapeGuideHandle) {
  const { width, height } = target.rect;
  const short = Math.min(width, height);
  const x = guide.base * width + guide.dx * (guide.short ? short : width);
  const y = guide.base * height + guide.dy * (guide.short ? short : height);
  return { x: target.shape?.flipH ? width - x : x, y: target.shape?.flipV ? height - y : y };
}

export function shapeAdjustment(target: PictureDragTarget, guide: ShapeGuideHandle | null, x: number, y: number) {
  const { rect } = target;
  const dx = x - rect.x - rect.width / 2, dy = y - rect.y - rect.height / 2;
  if (!guide) return { shapeRotation: Math.round((Math.atan2(dy, dx) * 180 / Math.PI + 450) % 360) };
  const local = rotateVector(dx, dy, -(target.rotation ?? 0));
  const short = Math.min(rect.width, rect.height);
  const value = (v: number, extent: number, flip?: boolean) => {
    const raw = (v * (flip ? -1 : 1) + (0.5 - guide.base) * extent) / Math.max(1, guide.short ? short : extent);
    const bounded = guide.base ? Math.min(100, Math.max(-100, raw)) : Math.min(guide.short ? 0.5 : 1, Math.max(0, raw));
    return Math.round(bounded * 100000) / 100000;
  };
  return {
    ...(guide.x ? { [`guide:${guide.x}`]: value(local.x, rect.width, target.shape?.flipH) } : {}),
    ...(guide.y ? { [`guide:${guide.y}`]: value(local.y, rect.height, target.shape?.flipV) } : {}),
  };
}

export function beginPictureDrag(target: PictureDragTarget, clientX: number, clientY: number): PictureDrag {
  return { target, startX: clientX, startY: clientY, dx: 0, dy: 0, dragging: false };
}

/** Moves the drag to a client point; `zoom` maps client pixels to page pixels. Dragging starts past the slop. */
export function movePictureDrag(drag: PictureDrag, clientX: number, clientY: number, zoom: number): PictureDrag {
  if (!Number.isFinite(zoom) || zoom <= 0) return drag;
  const clientDx = clientX - drag.startX;
  const clientDy = clientY - drag.startY;
  const dragging = drag.dragging || Math.hypot(clientDx, clientDy) > PICTURE_DRAG_SLOP_PX;
  return { ...drag, dragging, dx: clientDx / zoom, dy: clientDy / zoom };
}

/** A picture move, or null without a drag or a valid inline drop. */
export function pictureDropIntent(drag: PictureDrag, drop: DocxSelectionPointIntent | null = null): PeerlessPropertyIntent | null {
  if (!drag.dragging) return null;
  if (drag.target.floating === false && !drag.target.shape) return drop ? { kind: 'moveEmbed', payload: {
    handle: drag.target.handle, expectVersion: drag.target.version, drop,
  } } : null;
  if (drag.dx === 0 && drag.dy === 0) return null;
  const { rect, handle, version } = drag.target;
  return { kind: 'moveObject', payload: {
    handle, expectVersion: version,
    hOffsetEmu: Math.round((rect.x + drag.dx) * EMU_PER_PX),
    vOffsetEmu: Math.round((rect.y + drag.dy) * EMU_PER_PX),
  } };
}
