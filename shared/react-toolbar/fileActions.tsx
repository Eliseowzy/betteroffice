import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { formatChord, matchesChord } from '../keyboard/chords';

type SaveResult = { fileName: string } | false | void;
type Request<T> = () => T | Promise<T>;

export interface FileRequests {
  /** Return true for built-in saving, or { fileName } after a successful host save. */
  onSaveRequest?: Request<SaveResult | true>;
  /** Enables Save As. Return { fileName } on success, false or void on cancellation. */
  onSaveAsRequest?: Request<SaveResult>;
  onOpen?: (file: File) => void | Promise<void>;
}

type Options = FileRequests & { readOnly?: boolean; onError?: (error: Error) => void };
type Status = 'saving' | 'saved';

export function useFileActions(source: unknown, name: string | undefined, options: Options) {
  const session = useMemo(() => ({ pending: false }), [source]);
  const active = useRef(session);
  useLayoutEffect(() => { active.current = session; }, [session]);
  const [result, setResult] = useState<{ session: typeof session; name?: string; status?: Status; error?: string }>();
  const current = result?.session === session ? result : undefined;
  const input = useRef<HTMLInputElement>(null);
  const menu = useRef<{ save?: () => void; open?: () => void; disabled: boolean } | null>(null);
  const { onOpen, onError, onSaveRequest, onSaveAsRequest, readOnly } = options;
  useEffect(() => {
    if (current?.status !== 'saved') return;
    const timer = setTimeout(() => setResult({ ...current, status: undefined }), 3000);
    return () => clearTimeout(timer);
  }, [current]);

  const actions = useMemo(() => {
    const fail = (cause: unknown) => onError?.(cause instanceof Error ? cause : new Error(String(cause)));
    async function run(request: NonNullable<FileRequests['onSaveRequest']>) {
      if (session.pending) return false;
      session.pending = true;
      setResult(previous => ({ session, name: previous?.session === session ? previous.name : undefined, status: 'saving' }));
      try {
        const answer = await request();
        if (answer && typeof answer === 'object') {
          if (active.current === session) setResult({ session, name: answer.fileName, status: 'saved' });
          return false;
        }
        return answer;
      } catch (cause) {
        if (active.current === session) setResult(previous => ({
          session, name: previous?.session === session ? previous.name : undefined,
          error: cause instanceof Error ? cause.message : String(cause),
        }));
        throw cause;
      } finally {
        session.pending = false;
        setResult(previous => previous?.session === session && previous.status === 'saving' ? { ...previous, status: undefined } : previous);
      }
    }
    const saveAs = !readOnly && onSaveAsRequest ? () => { void run(onSaveAsRequest).catch(fail); } : undefined;
    const open = !readOnly && onOpen ? () => input.current?.click() : undefined;
    const keyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.nativeEvent.isComposing || readOnly || !menu.current) return;
      if (event.target instanceof Element && event.target.closest('[aria-modal="true"]')) return;
      const action = saveAs && matchesChord('Mod+Shift+s', event) ? saveAs
        : saveAs && matchesChord('Mod+s', event) ? menu.current.save
        : open && matchesChord('Mod+o', event) ? menu.current.open : null;
      if (!action) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat && (action === menu.current.open || !menu.current.disabled)) action();
    };
    return {
      input, menu, open, saveAs, keyDown,
      select: (file: File) => { void Promise.resolve().then(() => onOpen?.(file)).catch(fail); },
      save: onSaveRequest && (() => run(onSaveRequest)),
    };
  }, [session, onOpen, onError, onSaveRequest, onSaveAsRequest, readOnly]);
  return { ...actions, name: current?.name ?? name, status: current?.status, error: current?.error };
}

export const FileContext = createContext<ReturnType<typeof useFileActions> | null>(null);
export const useFiles = () => useContext(FileContext);


type Item = { shortcut?: string | null; disabled?: boolean; onClick?: () => void };

export function useFileMenu(save: Item, open?: Item) {
  const files = useFiles();
  const menu = files?.menu;
  useLayoutEffect(() => {
    if (!menu) return;
    menu.current = {
      save: save.shortcut === formatChord('Mod+s') ? save.onClick : undefined,
      open: open ? !open.disabled && open.shortcut === formatChord('Mod+o') ? open.onClick : undefined : files?.open,
      disabled: !!save.disabled,
    };
    return () => { menu.current = null; };
  }, [menu, save, open, files?.open]);
  return files;
}
