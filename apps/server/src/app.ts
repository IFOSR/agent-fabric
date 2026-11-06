import fs from 'node:fs';
import path from 'node:path';
import Fastify, { type FastifyInstance } from 'fastify';
import cookie from '@fastify/cookie';
import multipart from '@fastify/multipart';
import fastifyStatic from '@fastify/static';
import type { Services } from './services';
import { registerPublicRoutes } from './api/public';
import { registerInternalRoutes } from './api/internal';
import { log } from './util/log';

export async function createApps(services: Services): Promise<{ publicApp: FastifyInstance; internalApp: FastifyInstance }> {
  const config = services.config;
  const publicApp = Fastify({
    logger: false,
    bodyLimit: 32 * 1024 * 1024,
    trustProxy: true,
    // SSE clients keep sockets open; shutdown must not hang on them.
    forceCloseConnections: true,
  });
  await publicApp.register(cookie);
  await publicApp.register(multipart, {
    limits: { fileSize: config.materials.maxFileBytes, files: 1 },
  });
  const requestStarted = new WeakMap<object, number>();
  publicApp.addHook('onRequest', async (req) => {
    requestStarted.set(req, Date.now());
  });
  publicApp.addHook('onResponse', async (req, reply) => {
    if (!req.url.startsWith('/api/')) return;
    const path = req.url.split('?')[0];
    if (path === '/api/health') return;
    const ms = Date.now() - (requestStarted.get(req) ?? Date.now());
    log.info('http.request', {
      method: req.method,
      path,
      status: reply.statusCode,
      ms,
      user: (req as any).cookies?.af_session ? 'session' : 'anonymous',
    });
  });
  registerPublicRoutes(publicApp, services, { devLogin: config.auth.allowDevLogin });

  const workbenchDist = path.join(config.repoRoot, 'apps', 'workbench', 'dist');
  if (fs.existsSync(workbenchDist)) {
    await publicApp.register(fastifyStatic, { root: workbenchDist, prefix: '/' });
    publicApp.setNotFoundHandler((req, reply) => {
      if (req.method === 'GET' && !req.url.startsWith('/api/')) {
        return reply
          .header('content-type', 'text/html; charset=utf-8')
          .header('cache-control', 'no-store')
          .send(fs.readFileSync(path.join(workbenchDist, 'index.html')));
      }
      return reply.code(404).send({ code: 'NOT_FOUND', message: 'not found' });
    });
  } else {
    publicApp.get('/', async () => ({
      service: 'agent-fabric',
      message: 'workbench is not built; run pnpm --filter @af/workbench build, or use the Vite dev server',
    }));
  }

  const internalApp = Fastify({
    logger: false,
    bodyLimit: 4 * 1024 * 1024,
    requestTimeout: 0,
    connectionTimeout: 0,
    forceCloseConnections: true,
  });
  registerInternalRoutes(internalApp, services);
  internalApp.addHook('onRequest', async (req) => {
    const remote = req.socket.remoteAddress ?? '';
    const loopback = ['127.0.0.1', '::1', '::ffff:127.0.0.1'].includes(remote);
    if (!loopback && process.env.AF_ALLOW_REMOTE_INTERNAL !== 'true') {
      log.warn('internal.remote.rejected', { remote, url: req.url });
      throw new Error('internal API only accepts loopback connections (set AF_ALLOW_REMOTE_INTERNAL=true behind a firewall for container runtimes)');
    }
  });

  return { publicApp, internalApp };
}
