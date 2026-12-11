import type { ProjectionAllowance } from './projectionParity.allowlist';

export const fields: readonly ProjectionAllowance[] = [
  { kind: 'sdt', path: 'deferred', reason: 'Inline controls use retained source controls.' },
];
