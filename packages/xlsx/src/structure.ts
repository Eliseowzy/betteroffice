import { XlsxStructureReplica } from './wasm/engine';
import { initWasm } from './wasm/loader';

type Tracks = { axis: 'Row' | 'Column'; at: number; count: number };

type ChartProperty =
  | { action: 'set_chart_title'; title: string | null }
  | { action: 'set_series'; series: number; name?: { text: string } | { ref: string }; categories?: string; values?: string };

/** Zero-based positions in the author's view. */
export type StructureChange =
  | { Insert: Tracks }
  | { Delete: Tracks }
  | { Input: { at: { row: number; col: number }; input: string } }
  | { RenameSheet: { name: string } }
  | { AddSheet: { name: string } }
  | { MoveSheet: { to: number } }
  | 'DeleteSheet'
  | { Chart: { frame: string; edit: ChartProperty } }
  | { MoveChart: { frame: string; dx: number; dy: number } }
  | { ResizeChart: { frame: string; edges: [number, number, number, number] } }
  | { Undo: { sequence: number } };

export interface StructureReplica {
  edit(sheet: number, change: StructureChange): number;
  stateVector(): Uint8Array;
  updateSince(vector?: Uint8Array): Uint8Array;
  receive(update: Uint8Array): void;
  /** Keep the raw JSON for lossless 64-bit actor IDs. */
  conflictsJson(): string;
  save(): Uint8Array;
  dispose(): void;
}

/** Experimental. Use a dedicated worker and a unique actor per writer. This room has its own wire format. */
export async function openStructureReplica(
  source: Uint8Array, actor: bigint, nowSerial?: number
): Promise<StructureReplica> {
  await initWasm();
  const peer = new XlsxStructureReplica(source, actor.toString(), nowSerial);
  return {
    edit(sheet, change) {
      if (!Number.isInteger(sheet) || sheet < 0 || sheet > 0xffffffff) throw new RangeError('Invalid sheet');
      return peer.edit(sheet, JSON.stringify(change));
    },
    stateVector: () => peer.stateVector(),
    updateSince: (vector = new Uint8Array()) => peer.updateSince(vector),
    receive: update => peer.receive(update),
    conflictsJson: () => peer.conflictsJson(),
    save: () => peer.save(),
    dispose: () => peer.free(),
  };
}

export type EditorInput = { formula: string } | { number: number } | { text: string };

/** Preserve identifiers and quoted text in command-based editors. */
export async function parseEditorInput(input: string): Promise<EditorInput> {
  await initWasm();
  return JSON.parse(XlsxStructureReplica.parseEditorInput(input));
}
