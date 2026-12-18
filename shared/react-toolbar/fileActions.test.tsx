import { GlobalRegistrator } from '@happy-dom/global-registrator';
import { afterAll, afterEach, expect, mock, test } from 'bun:test';
import { isMacPlatform } from '../keyboard/format';
import { FileContext, useFileActions, type FileRequests } from './fileActions';
import { FileMenu } from './FileMenu';

const ownsDom = !GlobalRegistrator.isRegistered;
if (ownsDom) GlobalRegistrator.register();
const { act, cleanup, fireEvent, render, waitFor } = await import('@testing-library/react');
afterEach(cleanup);
afterAll(async () => { if (ownsDom) await GlobalRegistrator.unregister(); });

function Editor({ source, ...requests }: FileRequests & { source: string; readOnly?: boolean }) {
  const files = useFileActions(source, source, requests);
  return <FileContext.Provider value={files}>
    <div data-testid="editor" onKeyDownCapture={files.keyDown}>
      <FileMenu extension="xlsx" t={key => key} save={{
        label: 'Save', shortcut: isMacPlatform() ? '⌘S' : 'Ctrl+S', state: { enabled: true },
        execute: async () => files.save?.(),
      }} />
    </div>
  </FileContext.Provider>;
}

const shortcut = { key: 's', ctrlKey: !isMacPlatform(), metaKey: isMacPlatform(), shiftKey: true };

test('Save As changes the name only on success and is scoped to the open document', async () => {
  const save = mock(() => ({ fileName: 'saved.xlsx' }));
  let cancel = false;
  const saveAs = mock(() => cancel ? false as const : { fileName: 'renamed.xlsx' });
  const view = render(<Editor source="one.xlsx" onSaveAsRequest={saveAs} onSaveRequest={save} />);
  const root = view.getByTestId('editor');
  fireEvent.keyDown(root, shortcut);
  await view.findByText('renamed.xlsx');
  expect(view.getByRole('status').textContent).toBe('toolbar.saved');
  cancel = true;
  fireEvent.keyDown(root, shortcut);
  await waitFor(() => expect(view.getByRole('status').textContent).toBe(''));
  expect(view.getByText('renamed.xlsx')).toBeTruthy();
  expect(save).not.toHaveBeenCalled();
  fireEvent.keyDown(root, { ...shortcut, shiftKey: false });
  await view.findByText('saved.xlsx');
  expect(save).toHaveBeenCalledTimes(1);
  view.rerender(<Editor source="two.xlsx" onSaveAsRequest={saveAs} />);
  expect(view.getByText('two.xlsx')).toBeTruthy();
  view.rerender(<Editor source="two.xlsx" readOnly onSaveAsRequest={saveAs} />);
  fireEvent.keyDown(root, shortcut);
  expect(saveAs).toHaveBeenCalledTimes(2);
});

test('a pending save cannot open another picker or rename a replacement document', async () => {
  let done!: (result: { fileName: string }) => void;
  const request = mock(() => new Promise<{ fileName: string }>(resolve => { done = resolve; }));
  const view = render(<Editor source="one.xlsx" onSaveAsRequest={request} />);
  const root = view.getByTestId('editor');
  fireEvent.keyDown(root, shortcut);
  fireEvent.keyDown(root, shortcut);
  expect(request).toHaveBeenCalledTimes(1);
  view.rerender(<Editor source="two.xlsx" onSaveAsRequest={request} />);
  await act(async () => done({ fileName: 'late.xlsx' }));
  expect(view.getByText('two.xlsx')).toBeTruthy();
  expect(view.getByRole('status').textContent).toBe('');
});

test('a failed save keeps the file name and exposes the host error until retry', async () => {
  const view = render(<Editor source="draft.xlsx" onSaveAsRequest={() => { throw new Error('Disk full'); }} />);
  fireEvent.keyDown(view.getByTestId('editor'), shortcut);
  await waitFor(() => expect(view.getByRole('alert').textContent).toBe('Disk full'));
  expect(view.getByText('draft.xlsx')).toBeTruthy();
  view.rerender(<Editor source="draft.xlsx" onSaveAsRequest={() => ({ fileName: 'final.xlsx' })} />);
  fireEvent.keyDown(view.getByTestId('editor'), shortcut);
  await waitFor(() => expect(view.getByText('final.xlsx')).toBeTruthy());
  expect(view.queryByRole('alert')).toBeNull();
});
