import { formatChord } from '../keyboard/format';
import { useFileMenu } from './fileActions';
import { OverflowMenu, type OverflowMenuEntry } from './OverflowMenu';
import { ToolbarSymbol } from './icons';
import { folderOpen, save as disk } from './symbols';

interface Props {
  extension: 'xlsx' | 'pptx';
  t(key: 'toolbar.groups.file' | 'toolbar.open' | 'toolbar.saveAs' | 'toolbar.saving' | 'toolbar.saved'): string;
  save: { label: string; shortcut: string | null; state: { enabled: boolean }; execute(): Promise<unknown> };
}

export function FileMenu({ extension, t, save }: Props) {
  const saveFile = () => void save.execute();
  const files = useFileMenu({ shortcut: save.shortcut, disabled: !save.state.enabled, onClick: saveFile });
  if (!files?.open && !files?.saveAs) return null;
  const disabled = !save.state.enabled || files.status === 'saving';
  const entries: OverflowMenuEntry[] = [];
  if (files.open) entries.push({ kind: 'item', id: 'open', label: t('toolbar.open'), icon: <ToolbarSymbol path={folderOpen} />,
    shortcut: formatChord('Mod+o'), onSelect: files.open });
  entries.push({ kind: 'item', id: 'save', label: save.label, icon: <ToolbarSymbol path={disk} />,
    disabled, shortcut: save.shortcut ?? undefined, onSelect: saveFile });
  if (files.saveAs) entries.push({ kind: 'item', id: 'saveAs', label: t('toolbar.saveAs'), icon: <ToolbarSymbol path={disk} />,
    disabled, shortcut: formatChord('Mod+Shift+s'), onSelect: files.saveAs });
  const label = t('toolbar.groups.file');
  return <div style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '4px 10px', background: '#fff', color: '#202124', fontSize: 13 }}>
    <OverflowMenu label={label} trigger={label} entries={entries}
      triggerStyle={({ hovered, open }) => ({ border: 0, borderRadius: 5, padding: '5px 9px', font: 'inherit',
        color: 'inherit', background: hovered || open ? '#eef0f3' : 'transparent', cursor: 'pointer' })} />
    <span style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{files.name}</span>
    <span role="status" style={{ color: '#5f6368', whiteSpace: 'nowrap' }}>{files.status && t(`toolbar.${files.status}`)}</span>
    {files.error && <span role="alert">{files.error}</span>}
    {files.open && <input hidden type="file" ref={files.input} accept={`.${extension}`} onChange={event => {
      const file = event.currentTarget.files?.[0];
      event.currentTarget.value = '';
      if (file) files.select(file);
    }} />}
  </div>;
}
