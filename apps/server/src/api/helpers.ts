import type { FastifyReply, FastifyRequest } from 'fastify';
import type { Services } from '../services';
import { AfError } from '../util/errors';
import type { UserContext } from '../core/coordinator';

export function requireUser(services: Services, req: FastifyRequest): UserContext {
  const user = services.auth.userFromRequest(req);
  return { id: user.id, name: user.name, permissions: user.permissions };
}

export function handleErrors(reply: FastifyReply, error: unknown): void {
  if (error instanceof AfError) {
    reply.code(error.status).send({ code: error.code, message: error.message, details: error.details ?? null });
    return;
  }
  const err = error as any;
  if (err?.statusCode && err.statusCode < 500) {
    reply.code(err.statusCode).send({ code: err.code ?? 'INVALID_INPUT', message: err.message });
    return;
  }
  reply.code(500).send({ code: 'INTERNAL', message: 'internal error' });
}

/** Basic CSRF defence for cookie-authenticated writes. */
export function checkOrigin(req: FastifyRequest): void {
  const origin = req.headers.origin;
  if (!origin) return;
  const host = req.headers.host;
  if (!host) return;
  try {
    const originHost = new URL(origin).host;
    if (originHost !== host) throw new AfError('FORBIDDEN', 'cross-origin write rejected');
  } catch (err) {
    if (err instanceof AfError) throw err;
    throw new AfError('FORBIDDEN', 'invalid origin header');
  }
}

export function asString(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}
