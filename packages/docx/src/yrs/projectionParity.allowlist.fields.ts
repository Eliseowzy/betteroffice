import type { ProjectionAllowance } from './projectionParity.allowlist';

export const fields: readonly ProjectionAllowance[] = [
  { kind: 'field', path: 'deferred', reason: 'Field embeds use retained source fields.' },
  { kind: 'unsourcedField', path: 'deferred', reason: 'A field with no source run is not written natively.' },
  { kind: 'tab', path: 'deferred', reason: 'Tab embeds use retained source tabs.' },
  { kind: 'break', path: 'deferred', reason: 'Line breaks use retained source runs.' },
  { kind: 'math', path: 'deferred', reason: 'Equations use retained source math.' },
  { kind: 'sdt', path: 'deferred', reason: 'Inline controls use retained source controls.' },
  { kind: 'noteRef', path: 'deferred', reason: 'Note references use retained source runs.' },
  { kind: 'field', path: 'blocks[].content[]', reason: 'Field lowering is deferred.' },
  { kind: 'field', path: 'blocks[].content[].content[]', reason: 'The source field code can retain its instruction or delimiter run.' },
  { kind: 'noteRef', path: 'blocks[].content[].content[].customMarkFollows', reason: 'A retained note reference can carry the source custom-mark flag.' },
];
