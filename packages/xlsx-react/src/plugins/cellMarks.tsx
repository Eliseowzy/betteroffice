import type { CSSProperties } from 'react';
import type { XlsxPluginContext, XlsxPluginGeometry } from './types';

type Cell = { row: number; col: number };

export function XlsxCellHighlights({ geometry, sheetId, cells, style }: {
  geometry: XlsxPluginGeometry;
  sheetId: string;
  cells: readonly Cell[];
  style?: CSSProperties;
}) {
  return <>{cells.map(({ row, col }) => {
    const rect = geometry.getCellRect({ sheetId, row, col });
    return rect && <span key={row + ':' + col} data-xlsx-highlight={row + ':' + col}
      style={{ background: '#1473e626', boxShadow: 'inset 0 0 0 2px #1473e6', ...style,
        pointerEvents: 'none', position: 'absolute', left: rect.x, top: rect.y, width: rect.width, height: rect.height }} />;
  })}</>;
}

export async function selectXlsxCell<S>(context: XlsxPluginContext<S>, sheet: string, { row, col }: Cell) {
  const { version } = context.snapshot;
  const result = await context.read.readCells({ ranges: [] });
  const sheetId = result.ok && result.sheets.find(s => s.name === sheet)?.sheetId;
  if (!sheetId || context.lifetimeSignal.aborted) return false;
  const at = { row, col };
  return (await context.navigation.selectCells({ sheetId, selection: { anchor: at, focus: at } }, { expectVersion: version })).ok;
}
