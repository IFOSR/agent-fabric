import { ERROR_CODES, type ErrorCode } from '@af/contracts';

export class AfError extends Error {
  readonly code: ErrorCode;
  readonly status: number;
  readonly details?: unknown;

  constructor(code: ErrorCode, message: string, details?: unknown) {
    super(message);
    this.name = 'AfError';
    this.code = code;
    this.status = ERROR_CODES[code] ?? 500;
    this.details = details;
  }
}

export function assert(condition: unknown, code: ErrorCode, message: string, details?: unknown): asserts condition {
  if (!condition) throw new AfError(code, message, details);
}

export function toErrorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}
