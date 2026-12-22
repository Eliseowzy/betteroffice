import { GlobalRegistrator } from '@happy-dom/global-registrator';
import { afterAll, afterEach, expect, mock, test } from 'bun:test';
import { useRef } from 'react';
import { usePinchZoom } from './usePinchZoom';

const ownsDom = !GlobalRegistrator.isRegistered;
if (ownsDom) GlobalRegistrator.register();
const { cleanup, render } = await import('@testing-library/react');
afterEach(cleanup);
afterAll(async () => { if (ownsDom) await GlobalRegistrator.unregister(); });

const clamp = (zoom: number) => Math.min(5, Math.max(0.1, zoom));

function Editor({ session, zoom, setZoom }: { session: string; zoom: number; setZoom: (value: number) => void }) {
  const viewport = useRef<HTMLDivElement>(null);
  usePinchZoom(viewport, session, zoom, setZoom, clamp);
  return <div ref={viewport} data-testid="viewport" />;
}

const frame = () => new Promise(resolve => requestAnimationFrame(resolve));

test('batches pinch deltas, respects zoom limits and drops pending steps on file change', async () => {
  const setZoom = mock((_value: number) => {});
  const view = render(<Editor session="one" zoom={1} setZoom={setZoom} />);
  const viewport = view.getByTestId('viewport');
  function wheel(options: WheelEventInit = {}) {
    const event = Object.assign(new Event('wheel', { cancelable: true }), { ctrlKey: true, deltaY: -20, ...options });
    viewport.dispatchEvent(event);
    return event.defaultPrevented;
  }
  expect(wheel({ ctrlKey: false })).toBe(false);
  expect(wheel({ altKey: true })).toBe(false);
  expect(wheel()).toBe(true);
  expect(wheel()).toBe(true);
  await frame();
  expect(setZoom).toHaveBeenCalledTimes(1);
  expect(setZoom.mock.calls[0]![0]).toBeCloseTo(Math.exp(0.2));
  view.rerender(<Editor session="one" zoom={4.9} setZoom={setZoom} />);
  wheel();
  await frame();
  expect(setZoom).toHaveBeenLastCalledWith(5);
  view.rerender(<Editor session="one" zoom={5} setZoom={setZoom} />);
  wheel({ deltaY: 20 });
  view.rerender(<Editor session="two" zoom={1} setZoom={setZoom} />);
  await frame();
  expect(setZoom).toHaveBeenCalledTimes(2);
});
