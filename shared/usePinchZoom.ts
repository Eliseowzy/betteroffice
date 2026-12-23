import { useLayoutEffect, useRef, type RefObject } from 'react';

type Point = { clientX: number; clientY: number };

function measure(touches: TouchList) {
  if (touches.length !== 2) return null;
  const [a, b] = touches;
  const distance = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
  return distance > 0 ? {
    distance, clientX: (a.clientX + b.clientX) / 2, clientY: (a.clientY + b.clientY) / 2,
  } : null;
}

function origin(el: HTMLElement, selector?: string) {
  const content = selector && el.querySelector(selector);
  if (content) return content.getBoundingClientRect();
  const rect = el.getBoundingClientRect();
  return { left: rect.left - el.scrollLeft, top: rect.top - el.scrollTop };
}

export function usePinchZoom(
  viewport: RefObject<HTMLElement | null>,
  session: unknown,
  zoom: number,
  setZoom: (scale: number) => void,
  clamp: (scale: number) => number,
  contentSelector?: string,
) {
  const scale = useRef(zoom);
  const anchor = useRef<{ x: number; y: number; point: Point; next: number } | null>(null);

  useLayoutEffect(() => {
    scale.current = zoom;
    const pending = anchor.current;
    anchor.current = null;
    const el = viewport.current;
    if (!el || !pending || pending.next !== zoom) return;
    const { left, top } = origin(el, contentSelector);
    el.scrollLeft += left + pending.x * zoom - pending.point.clientX;
    el.scrollTop += top + pending.y * zoom - pending.point.clientY;
  }, [zoom, viewport, contentSelector]);

  useLayoutEffect(() => {
    const el = viewport.current;
    if (!el || session == null) return;
    let frame: number | undefined;
    let touch: ReturnType<typeof measure> = null;
    const step = (factor: number, point: Point, from = point) => {
      const pending = anchor.current;
      const current = pending?.next ?? scale.current;
      const next = clamp(current * factor);
      if (next === current) return;
      if (pending) {
        pending.next = next;
        pending.point = point;
      } else {
        const { left, top } = origin(el, contentSelector);
        const x = (from.clientX - left) / current;
        const y = (from.clientY - top) / current;
        anchor.current = { x, y, point, next };
      }
      frame ??= requestAnimationFrame(() => {
        frame = undefined;
        const target = anchor.current?.next;
        if (target === scale.current) anchor.current = null;
        else if (target !== undefined) setZoom(target);
      });
    };
    const wheel = (event: WheelEvent) => {
      if (!event.ctrlKey || event.altKey || event.metaKey || !event.cancelable) return;
      event.preventDefault();
      const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16
        : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? el.clientHeight : 1;
      const delta = Math.max(-50, Math.min(50, event.deltaY * unit));
      step(Math.exp(-delta * 0.005), event);
    };
    const reset = (event: TouchEvent) => {
      touch = measure(event.touches);
      if (touch && event.cancelable) event.preventDefault();
    };
    const move = (event: TouchEvent) => {
      const previous = touch;
      reset(event);
      if (previous && touch) step(touch.distance / previous.distance, touch, previous);
    };
    el.addEventListener('wheel', wheel, { passive: false });
    el.addEventListener('touchstart', reset, { passive: false });
    el.addEventListener('touchmove', move, { passive: false });
    el.addEventListener('touchend', reset);
    el.addEventListener('touchcancel', reset);
    return () => {
      if (frame !== undefined) cancelAnimationFrame(frame);
      anchor.current = null;
      el.removeEventListener('wheel', wheel);
      el.removeEventListener('touchstart', reset);
      el.removeEventListener('touchmove', move);
      el.removeEventListener('touchend', reset);
      el.removeEventListener('touchcancel', reset);
    };
  }, [viewport, session, setZoom, clamp, contentSelector]);
}
