import type { ProjectionAllowance } from './projectionParity.allowlist';

export const markers: readonly ProjectionAllowance[] = [
  { kind: 'field', path: 'deferred', reason: 'Comment references use retained source runs.' },
  { kind: 'unsourcedCommentReference', path: 'deferred', reason: 'A comment reference with no source run is not written natively.' },
  { kind: 'commentRanges', path: 'deferred', reason: 'Comment ranges await native lowering.' },
  { kind: 'field', path: 'blocks[].content[].content[]', reason: 'Comment reference lowering is deferred.' },
  { kind: 'commentRanges', path: 'blocks[].content[]', reason: 'Comment side ranges are deferred.' },
];
