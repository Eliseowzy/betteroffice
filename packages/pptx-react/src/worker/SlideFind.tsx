import { useEffect, useRef, useState } from 'react';
import type { PptxFindResult } from '@betteroffice/pptx';
import { useTranslation } from '../i18n';
import type { PptxAsyncEditorApi } from './createPeerlessEditorApi';

type Results = Extract<PptxFindResult, { ok: true }> & { index: number };

export function SlideFind({ api, slideNumber, close }: {
  api: PptxAsyncEditorApi;
  slideNumber: (id: string) => number;
  close: () => void;
}) {
  const { t } = useTranslation();
  const [results, setResults] = useState<Results>();
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const generation = useRef(0);
  useEffect(() => () => { generation.current++; }, []);

  const step = async (direction: number) => {
    const text = input.current?.value;
    if (!text || busy) return;
    const current = generation.current;
    setBusy(true);
    setError('');
    try {
      const found = results && results.version === await api.version() ? results : await api.findText({ text, limit: 10000 });
      if (generation.current !== current || !found) return;
      if (!found.ok) return setError(found.failure.message);
      const count = found.matches.length;
      const start = found === results ? results.index : direction > 0 ? -1 : 0;
      const index = count ? (start + direction + count) % count : -1;
      const match = found.matches[index];
      if (match) {
        const slide = slideNumber(match.range.slideId);
        if (!slide || !await api.goToSlide(slide)) return setError(t('worker.disabled'));
        if (generation.current !== current) return;
        await api.selectText({ slide, shapeId: match.range.shapeId, storyId: match.range.storyId,
          start: match.range.start, end: match.range.end });
      }
      if (generation.current === current) setResults({ ...found, index });
    } catch (cause) {
      if (generation.current === current) setError(String(cause));
    } finally {
      if (generation.current === current) setBusy(false);
    }
  };

  return <div role="search" aria-label={t('find.label')}
    style={{ display: 'flex', gap: 6, alignItems: 'center', padding: 8, background: '#fff', color: '#202124',
      borderBottom: '1px solid #dadce0', fontSize: 14 }}
    onKeyDown={(event) => {
      if (event.nativeEvent.isComposing) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        close();
      } else if (event.key === 'Enter' && event.target === input.current) {
        event.preventDefault();
        void step(event.shiftKey ? -1 : 1);
      }
    }}>
    <input ref={input} autoFocus aria-label={t('find.label')} placeholder={t('find.label')}
      style={{ minWidth: 0, padding: '4px 8px', border: '1px solid #dadce0', borderRadius: 4 }}
      onChange={() => { generation.current++; setResults(undefined); setError(''); setBusy(false); }} />
    <span role="status">{error || (results && `${results.index + 1} / ${results.matches.length}${results.truncated ? '+' : ''}`)}</span>
    <button type="button" aria-label={t('find.previous')} onClick={() => void step(-1)}>↑</button>
    <button type="button" aria-label={t('find.next')} onClick={() => void step(1)}>↓</button>
    <button type="button" aria-label={t('find.close')} onClick={close}>×</button>
  </div>;
}
