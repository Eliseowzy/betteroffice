import type { XlsxCommandResult } from './types';

export type XlsxStructureCommand =
  | 'insertRows' | 'deleteRows' | 'insertColumns' | 'deleteColumns'
  | 'insertSheet' | 'deleteSheet' | 'renameSheet' | 'moveSheet';

/** Worksheet, row and column indices are zero-based. */
export type XlsxStructureOperation =
  | { type: 'insertRows' | 'deleteRows' | 'insertCols' | 'deleteCols'; sheet: number; at: number; count: number }
  | { type: 'addSheet'; index: number; name: string }
  | { type: 'removeSheet'; index: number }
  | { type: 'renameSheet'; sheet: number; name: string }
  | { type: 'moveSheet'; from: number; to: number };

export interface XlsxStructureRequest {
  epoch: string;
  /** Local worker version, not a host revision. */
  version: string;
  sheetId: string;
  operation: XlsxStructureOperation;
}

export type XlsxStructureCapabilities = Partial<Record<XlsxStructureCommand, {
  mode: 'host' | 'readonly' | 'unsupported';
  reason?: string;
  requiresOnline: boolean;
}>>;

/** One adapter per collaborative worker room. Omitted commands stay disabled. */
export interface XlsxStructureHost {
  /** Opt into command-only editing. Other local workbook mutations are disabled. */
  readonly input?: XlsxInputHost;
  readonly epoch: string;
  /** Report offline operations as unavailable and notify subscribers on changes. */
  capabilities(): XlsxStructureCapabilities;
  /** Revalidate permissions and target, coordinate the edit, then supply the committed baseline to the editor. */
  execute(request: XlsxStructureRequest): Promise<XlsxCommandResult>;
  subscribe(listener: () => void): () => void;
}

export interface XlsxHostCell {
  sheet: number;
  row: number;
  col: number;
  value: string;
}

/** The host replaces the baseline after each accepted write. */
export interface XlsxInputHost {
  draft?(cell: XlsxHostCell | null): void;
  commit(cell: XlsxHostCell): Promise<XlsxCommandResult>;
  undo?(): Promise<XlsxCommandResult>;
  redo?(): Promise<XlsxCommandResult>;
}
