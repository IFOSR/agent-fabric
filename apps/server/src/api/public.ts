import fs from 'node:fs';
import path from 'node:path';
import type { FastifyInstance } from 'fastify';
import { AnswerRequestInputSchema, CreateTaskInputSchema, PERMISSIONS, type Permission, type SseEvent } from '@af/contracts';
import type { Services } from '../services';
import type { UserContext } from '../core/coordinator';
import { AfError } from '../util/errors';
import { checkOrigin, asString, requireUser } from './helpers';
import { rowToEvent } from '../audit/audit';
import { nowIso } from '../util/ids';
import { guessMime } from '../core/materials';
import { reportReviewState } from '../core/report-review';

export function registerPublicRoutes(app: FastifyInstance, services: Services, opts: { devLogin: boolean }): void {
  const { db, coordinator, auth, human, audit, blobs, taskFs, materials, config } = services;

  app.setErrorHandler((error, req, reply) => {
    if (error instanceof AfError) {
      reply.code(error.status).send({ code: error.code, message: error.message, details: error.details ?? null });
      return;
    }
    const err = error as any;
    if (err?.statusCode && err.statusCode < 500) {
      reply.code(err.statusCode).send({ code: 'INVALID_INPUT', message: err.message });
      return;
    }
    services.config.repoRoot;
    // eslint-disable-next-line no-console
    process.stderr.write(`${JSON.stringify({ level: 'error', msg: 'request.failed', url: req.url, error: err?.message, stack: err?.stack })}\n`);
    reply.code(500).send({ code: 'INTERNAL', message: 'internal error' });
  });

  /* ---------------- session ---------------- */

  app.get('/api/settings', async (req) => {
    requireUser(services, req);
    return services.settings.get();
  });

  app.put('/api/settings', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    const body = (req.body ?? {}) as { modelProfile?: string; disabledRoles?: string[] };
    return services.settings.update({
      modelProfile: asString(body.modelProfile),
      disabledRoles: Array.isArray(body.disabledRoles) ? body.disabledRoles.filter((r) => typeof r === 'string') : undefined,
    });
  });

  app.post('/api/settings/providers', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    const body = (req.body ?? {}) as { id?: string; name?: string };
    return services.settings.addProvider({ id: asString(body.id) ?? '', name: asString(body.name) ?? '' });
  });

  app.delete('/api/settings/providers/:providerId', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    return services.settings.deleteProvider((req.params as { providerId: string }).providerId);
  });

  app.post('/api/settings/profiles', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    const body = (req.body ?? {}) as { id?: string; provider?: string; name?: string; maxTokens?: number };
    return services.settings.addProfile({
      id: asString(body.id) ?? '',
      provider: asString(body.provider) ?? '',
      name: asString(body.name) ?? '',
      maxTokens: typeof body.maxTokens === 'number' ? body.maxTokens : undefined,
    });
  });

  app.delete('/api/settings/profiles/:profileId', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    return services.settings.deleteProfile((req.params as any).profileId);
  });

  app.post('/api/settings/agents', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    const body = (req.body ?? {}) as any;
    return services.settings.saveAgent({
      id: asString(body.id) ?? '',
      name: asString(body.name),
      description: asString(body.description),
      prompt: asString(body.prompt),
      tools: Array.isArray(body.tools) ? body.tools.filter((t: unknown) => typeof t === 'string') : undefined,
      skills: Array.isArray(body.skills) ? body.skills.filter((s: unknown) => typeof s === 'string') : undefined,
      modelProfile: body.modelProfile === null ? null : asString(body.modelProfile),
      enabled: typeof body.enabled === 'boolean' ? body.enabled : undefined,
    }, true);
  });

  app.put('/api/settings/agents/:agentId', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    const body = (req.body ?? {}) as any;
    return services.settings.saveAgent({
      id: (req.params as any).agentId,
      name: asString(body.name),
      description: asString(body.description),
      prompt: asString(body.prompt),
      tools: Array.isArray(body.tools) ? body.tools.filter((t: unknown) => typeof t === 'string') : undefined,
      skills: Array.isArray(body.skills) ? body.skills.filter((s: unknown) => typeof s === 'string') : undefined,
      modelProfile: body.modelProfile === null ? null : asString(body.modelProfile),
      enabled: typeof body.enabled === 'boolean' ? body.enabled : undefined,
    });
  });

  app.delete('/api/settings/agents/:agentId', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    services.auth.requireGlobal(user, 'settings:manage');
    return services.settings.deleteAgent((req.params as any).agentId);
  });

  app.get('/api/meta', async () => ({
    projectId: config.projectId,
    scenario: (() => {
      const bundle = services.scenarios.get();
      return {
        id: bundle.id,
        version: bundle.version,
        digest: bundle.digest,
        roles: Object.entries(bundle.manifest.roles).map(([id, role]) => ({ id, tools: role.tools })),
        approvalRequired: bundle.manifest.approvalRequired,
        limits: bundle.manifest.limits,
      };
    })(),
    piMode: config.pi.mode,
    runtime: config.runtime.backend,
    model: (() => {
      const active = services.settings.get();
      const profile = services.settings.profile(active.modelProfile);
      return {
        profile: active.modelProfile,
        provider: profile?.provider ?? null,
        name: profile?.name ?? null,
        maxTokens: profile?.maxTokens ?? null,
        credentialSource: 'pi-host',
      };
    })(),
    limits: config.policies.limits,
    devLogin: opts.devLogin,
    users: opts.devLogin ? config.users.map((u) => ({ id: u.id, name: u.name, permissions: u.permissions })) : [],
  }));

  app.post('/api/session/login', async (req, reply) => {
    checkOrigin(req);
    if (!opts.devLogin || !config.auth.allowDevLogin) throw new AfError('FORBIDDEN', 'dev login is disabled');
    const body = (req.body ?? {}) as { userId?: string };
    const userId = asString(body.userId);
    if (!userId || !config.users.some((u) => u.id === userId)) throw new AfError('NOT_FOUND', 'unknown user');
    const token = auth.createSessionToken(userId);
    reply.setCookie('af_session', token, {
      path: '/',
      httpOnly: true,
      sameSite: 'lax',
      secure: process.env.AF_SECURE_COOKIES === 'true',
      maxAge: config.auth.sessionTtlSeconds,
    });
    const user = config.users.find((u) => u.id === userId)!;
    return { user: { id: user.id, name: user.name, permissions: user.permissions } };
  });

  app.post('/api/session/logout', async (req, reply) => {
    checkOrigin(req);
    reply.clearCookie('af_session', { path: '/' });
    return { ok: true };
  });

  app.get('/api/session', async (req) => {
    const user = requireUser(services, req);
    const includeHidden = (req.query as any)?.includeHidden === '1';
    const rows = db.read((d) =>
      d
        .prepare(
          `SELECT t.*, EXISTS(SELECT 1 FROM hidden_tasks h WHERE h.task_id=t.id AND h.subject_id=?) AS hidden
             FROM tasks t
            WHERE EXISTS (SELECT 1 FROM task_access ta WHERE ta.task_id=t.id AND ta.subject_id=?)
              AND (? = 1 OR NOT EXISTS (SELECT 1 FROM hidden_tasks h WHERE h.task_id=t.id AND h.subject_id=?))
            ORDER BY t.updated_at DESC LIMIT 200`,
        )
        .all(user.id, user.id, includeHidden ? 1 : 0, user.id),
    ) as any[];
    return {
      user,
      tasks: rows.map((t) => ({
        id: t.id,
        title: t.title,
        status: t.status,
        updatedAt: t.updated_at,
        ownerId: t.owner_id,
        scenarioId: t.scenario_id,
        hidden: Boolean(t.hidden),
      })),
    };
  });

  /* ---------------- tasks ---------------- */

  app.post('/api/tasks', async (req, reply) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const parsed = CreateTaskInputSchema.safeParse(req.body ?? {});
    if (!parsed.success) throw new AfError('INVALID_INPUT', parsed.error.issues.map((i) => i.message).join('; '));
    const idempotencyKey = asString(req.headers['idempotency-key']);
    const snapshot = await coordinator.createTask(user, parsed.data, idempotencyKey);
    reply.code(201);
    return snapshot;
  });

  app.get('/api/tasks/:id', async (req) => {
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    return coordinator.getSnapshot(user, taskId);
  });

  app.post('/api/tasks/:id/materials', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    services.auth.requireTaskPermission(user, taskId, 'operate');
    const file = await (req as any).file();
    if (!file) throw new AfError('INVALID_INPUT', 'multipart file field is required');
    const clientMaterialId = asString(file.fields?.clientMaterialId?.value) ?? asString(file.fields?.clientMaterialId);
    const buffer = await file.toBuffer();
    const uploaded = await materials.upload({
      taskId,
      userId: user.id,
      filename: file.filename,
      mime: file.mimetype ?? guessMime(file.filename),
      buffer,
      clientMaterialId,
    });
    return {
      materialVersionId: uploaded.id,
      name: uploaded.name,
      size: uploaded.size,
      digest: uploaded.blob_digest,
    };
  });

  /** Dev/demo helper: copy the scenario's bundled sample materials into the task. */
  app.post('/api/tasks/:id/samples', async (req) => {
    checkOrigin(req);
    if (!opts.devLogin) throw new AfError('FORBIDDEN', 'sample materials are only available in demo mode');
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    services.auth.requireTaskPermission(user, taskId, 'operate');
    const task = db.read((d) => d.prepare('SELECT scenario_snapshot_id FROM tasks WHERE id=?').get(taskId)) as
      | { scenario_snapshot_id: string }
      | undefined;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    const samplesDir = path.join(taskFs.snapshotDir(taskId, task.scenario_snapshot_id), 'samples');
    if (!fs.existsSync(samplesDir)) throw new AfError('NOT_FOUND', 'scenario has no bundled samples');
    const uploaded = [];
    for (const name of fs.readdirSync(samplesDir).sort()) {
      const abs = path.join(samplesDir, name);
      if (!fs.statSync(abs).isFile()) continue;
      const material = await materials.upload({
        taskId,
        userId: user.id,
        filename: name,
        mime: guessMime(name),
        buffer: fs.readFileSync(abs),
        clientMaterialId: `sample:${name}`,
      });
      uploaded.push({ name, materialVersionId: material.id });
    }
    return { uploaded };
  });

  app.post('/api/tasks/:id/messages', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    const body = (req.body ?? {}) as { content?: string; clientMessageId?: string };
    const content = asString(body.content);
    if (!content) throw new AfError('INVALID_INPUT', 'content is required');
    return coordinator.addUserMessage(user, taskId, content, asString(body.clientMessageId));
  });

  app.post('/api/tasks/:id/requests/:requestId/answer', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const { id: taskId, requestId } = req.params as any;
    const permissions = auth.permissionsFor(user, taskId);
    const request = human.get(requestId);
    if (!request || request.task_id !== taskId) throw new AfError('NOT_FOUND', 'request not found');
    if (request.kind === 'approval') {
      if (!permissions.includes('approve')) throw new AfError('FORBIDDEN', 'missing approve permission for this task');
    } else if (!permissions.includes('answer')) {
      throw new AfError('FORBIDDEN', 'missing answer permission for this task');
    }
    const parsed = AnswerRequestInputSchema.safeParse(req.body ?? {});
    if (!parsed.success) throw new AfError('INVALID_INPUT', parsed.error.issues.map((i) => i.message).join('; '));
    const outcome = await coordinator.answerRequest({ user, taskId, requestId, body: parsed.data, permissions });
    return {
      request: outcome.request,
      factCommitted: outcome.factCommitted,
      replayed: outcome.replayed,
    };
  });

  app.post('/api/tasks/:id/executions/:executionId/recover', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const { id: taskId, executionId } = req.params as any;
    services.auth.requireTaskPermission(user, taskId, 'operate');
    const mode = asString((req.body as any)?.mode);
    if (!mode || !['review', 'redelegate', 'main', 'skip'].includes(mode)) {
      throw new AfError('INVALID_INPUT', 'mode must be review|redelegate|main|skip');
    }
    return coordinator.recoverExecution(user, taskId, executionId, mode as any);
  });

  app.post('/api/tasks/:id/hide', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    services.auth.requireTaskPermission(user, taskId, 'view');
    await db.write(taskId, 'task.hide', (tx) => {
      tx.db.prepare('INSERT OR IGNORE INTO hidden_tasks (task_id, subject_id, hidden_at) VALUES (?, ?, ?)').run(taskId, user.id, nowIso());
      tx.audit({ type: 'task.updated', actor: { type: 'user', id: user.id }, payload: { action: 'hide_from_list' } });
    });
    return { ok: true };
  });

  app.post('/api/tasks/:id/unhide', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    services.auth.requireTaskPermission(user, taskId, 'view');
    await db.write(taskId, 'task.unhide', (tx) => {
      tx.db.prepare('DELETE FROM hidden_tasks WHERE task_id=? AND subject_id=?').run(taskId, user.id);
      tx.audit({ type: 'task.updated', actor: { type: 'user', id: user.id }, payload: { action: 'show_in_list' } });
    });
    return { ok: true };
  });

  app.post('/api/tasks/:id/report/confirm', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    services.auth.requireTaskPermission(user, taskId, 'operate');
    const versionId = asString((req.body as { reportVersionId?: string } | null)?.reportVersionId);
    if (!versionId) throw new AfError('INVALID_INPUT', '请指定要确认的报告版本，并刷新页面后重试');
    await db.write(taskId, 'report.confirm', (tx) => {
      const task = tx.db.prepare('SELECT status FROM tasks WHERE id=?').get(taskId) as { status: string } | undefined;
      if (!task) throw new AfError('NOT_FOUND', 'task not found');
      if (task.status === 'STOPPED' || task.status === 'STOPPING') throw new AfError('STOPPED', 'task is stopped');
      const review = reportReviewState(tx.db, taskId);
      if (!review || review.versionId !== versionId) throw new AfError('VERSION_CONFLICT', '报告版本已更新，请刷新后复核最新版本');
      if (review.state === 'superseded') throw new AfError('STATE_CONFLICT', '已收到新的意见，请等待新版本报告生成后再复核');
      if (review.state === 'confirmed') return;
      const report = tx.db.prepare('SELECT * FROM artifact_versions WHERE id=? AND task_id=?').get(versionId, taskId) as any;
      tx.db.prepare("UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?").run(nowIso(), taskId);
      tx.audit({
        type: 'report.confirmed',
        actor: { type: 'user', id: user.id },
        payload: { reportVersionId: report.id, digest: report.blob_digest, version: report.version, confirmedBy: user.id, confirmedAt: nowIso() },
      });
    });
    return coordinator.getSnapshot(user, taskId);
  });

  app.post('/api/tasks/:id/stop', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    return coordinator.stopTask(user, (req.params as any).id);
  });

  app.post('/api/tasks/:id/recover', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    return coordinator.recoverTask(user, (req.params as any).id);
  });

  app.post('/api/tasks/:id/access', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    const task = db.read((d) => d.prepare('SELECT owner_id FROM tasks WHERE id=?').get(taskId)) as { owner_id: string } | undefined;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    if (task.owner_id !== user.id) throw new AfError('FORBIDDEN', 'only the task owner can grant access');
    const body = (req.body ?? {}) as { subjectId?: string; permissions?: string[] };
    if (!body.subjectId || !Array.isArray(body.permissions)) throw new AfError('INVALID_INPUT', 'subjectId and permissions are required');
    if (!config.users.some((u) => u.id === body.subjectId)) throw new AfError('NOT_FOUND', 'unknown user');
    const permissions = body.permissions.filter((p): p is Permission => (PERMISSIONS as readonly string[]).includes(p));
    await db.write(taskId, 'access.grant', (tx) => {
      for (const permission of permissions) {
        tx.db.prepare('INSERT OR IGNORE INTO task_access (task_id, subject_id, permission) VALUES (?, ?, ?)').run(taskId, body.subjectId, permission);
      }
      tx.audit({
        type: 'permission.granted',
        actor: { type: 'user', id: user.id },
        payload: { subjectId: body.subjectId, permissions },
      });
    });
    return { ok: true, permissions };
  });

  /* ---------------- SSE ---------------- */

  app.get('/api/tasks/:id/events', async (req, reply) => {
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    auth.requireTaskPermission(user, taskId, 'view');
    const query = req.query as any;
    const afterParam = Number(query.after ?? req.headers['last-event-id'] ?? 0);
    const after = Number.isFinite(afterParam) ? afterParam : 0;

    reply.raw.writeHead(200, {
      'content-type': 'text/event-stream; charset=utf-8',
      'cache-control': 'no-cache, no-transform',
      connection: 'keep-alive',
      'x-accel-buffering': 'no',
    });

    let lastSent = after;
    const live: SseEvent[] = [];
    let closed = false;
    const send = (event: SseEvent) => {
      if (closed) return;
      if (event.seq !== undefined && event.seq <= lastSent) return;
      if (event.seq !== undefined) lastSent = event.seq;
      if (event.seq !== undefined) reply.raw.write(`id: ${event.seq}\n`);
      reply.raw.write(`event: ${event.type}\n`);
      reply.raw.write(`data: ${JSON.stringify(event.data)}\n\n`);
    };

    const unsubscribe = services.hub.subscribe(taskId, (event) => {
      const sse: SseEvent = { seq: event.seq, type: 'af.event', data: event };
      if (reply.raw.writableLength > 512 * 1024) {
        if (live.length < 2000) live.push(sse);
      } else {
        send(sse);
      }
    });
    const unsubscribeDelta = services.hub.subscribeDeltas(taskId, (delta) => {
      send({ type: 'message.delta', data: delta });
    });
    const heartbeat = setInterval(() => {
      if (closed) return;
      for (const queued of live.splice(0)) send(queued);
      reply.raw.write(`event: heartbeat\ndata: {}\n\n`);
    }, 15_000);
    heartbeat.unref?.();

    const cleanup = () => {
      if (closed) return;
      closed = true;
      clearInterval(heartbeat);
      unsubscribe();
      unsubscribeDelta();
    };
    req.raw.on('close', cleanup);

    // Replay persisted events after the client's cursor. The subscription is
    // already active, so events arriving during the replay are buffered and
    // deduplicated by sequence.
    const history = db.read((d) =>
      d.prepare('SELECT * FROM audit_events WHERE task_id=? AND seq>? ORDER BY seq LIMIT 2000').all(taskId, after),
    ) as any[];
    reply.raw.write(`event: ready\ndata: ${JSON.stringify({ cursor: lastSent, taskId })}\n\n`);
    for (const row of history) send({ seq: row.seq, type: 'af.event', data: rowToEvent(row) });
    for (const event of live.splice(0)) send(event);
  });

  /* ---------------- artifacts / audit / lineage ---------------- */

  app.get('/api/tasks/:id/artifacts/:versionId', async (req, reply) => {
    const user = requireUser(services, req);
    const { id: taskId, versionId } = req.params as any;
    auth.requireTaskPermission(user, taskId, 'view');
    const version = db.read((d) => d.prepare('SELECT * FROM artifact_versions WHERE id=? AND task_id=?').get(versionId, taskId)) as any;
    if (!version) throw new AfError('NOT_FOUND', 'artifact version not found');
    const buffer = blobs.read(version.blob_digest);
    const displayName = version.kind === 'report' && !/\.md$/i.test(version.name) ? `${version.name}.md` : version.name;
    const asciiName = displayName.replace(/[^\x20-\x7e]/g, '_').replace(/"/g, '_') || 'download';
    reply
      .header('content-type', version.mime || 'application/octet-stream')
      .header('content-disposition', `attachment; filename="${asciiName}"; filename*=UTF-8''${encodeURIComponent(displayName)}`)
      .header('x-af-digest', version.blob_digest)
      .send(buffer);
  });

  app.get('/api/tasks/:id/findings/:findingId/lineage', async (req) => {
    const user = requireUser(services, req);
    const { id: taskId, findingId } = req.params as any;
    auth.requireTaskPermission(user, taskId, 'view');
    return audit.lineage(taskId, findingId);
  });

  app.get('/api/tasks/:id/audit', async (req) => {
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    auth.requireTaskPermission(user, taskId, 'audit');
    const q = req.query as any;
    return audit.query(taskId, {
      type: q.type,
      executionId: q.executionId,
      actorId: q.actorId,
      from: q.from,
      to: q.to,
      limit: q.limit ? Number(q.limit) : undefined,
      offset: q.offset ? Number(q.offset) : undefined,
    });
  });

  app.post('/api/tasks/:id/audit-exports', async (req) => {
    checkOrigin(req);
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    auth.requireTaskPermission(user, taskId, 'export');
    const result = await audit.export(taskId, user.id);
    return {
      exportId: result.exportId,
      manifestDigest: result.manifestDigest,
      files: result.files.map((f) => ({ ...f, url: `/api/tasks/${taskId}/exports/${result.exportId}/files/${encodeURIComponent(f.path)}` })),
      dir: path.relative(taskFs.dataDir, result.dir),
    };
  });

  app.get('/api/tasks/:id/exports/:exportId', async (req) => {
    const user = requireUser(services, req);
    const { id: taskId, exportId } = req.params as any;
    auth.requireTaskPermission(user, taskId, 'export');
    const manifestPath = path.join(taskFs.exportsDir(taskId), exportId, 'manifest.json');
    if (!fs.existsSync(manifestPath)) throw new AfError('NOT_FOUND', 'export not found');
    return JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  });

  app.get('/api/tasks/:id/exports/:exportId/files/*', async (req, reply) => {
    const user = requireUser(services, req);
    const { id: taskId, exportId } = req.params as any;
    auth.requireTaskPermission(user, taskId, 'export');
    const rel = (req.params as any)['*'] as string;
    const root = path.join(taskFs.exportsDir(taskId), exportId);
    const abs = path.resolve(root, rel);
    if (!abs.startsWith(root + path.sep) || !fs.existsSync(abs)) throw new AfError('NOT_FOUND', 'export file not found');
    reply.header('content-type', guessMime(abs)).send(fs.readFileSync(abs));
  });

  app.get('/api/tasks/:id/archives', async (req) => {
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    auth.requireTaskPermission(user, taskId, 'view');
    return { archives: audit.archives(taskId) };
  });

  app.get('/api/tasks/:id/context', async (req) => {
    const user = requireUser(services, req);
    const taskId = (req.params as any).id;
    auth.requireTaskPermission(user, taskId, 'view');
    return {
      entries: services.context.history(taskId),
      snapshots: db.read((d) =>
        d
          .prepare('SELECT id, execution_id, context_version, requirement_version, digest, created_at FROM context_snapshots WHERE task_id=? ORDER BY created_at')
          .all(taskId),
      ),
    };
  });

  app.get('/api/health', async () => ({
    ok: true,
    tasks: (db.read((d) => d.prepare('SELECT COUNT(*) AS n FROM tasks').get()) as { n: number }).n,
    executions: (db.read((d) => d.prepare('SELECT COUNT(*) AS n FROM executions').get()) as { n: number }).n,
    writes: services.db.writeStats,
  }));
}
