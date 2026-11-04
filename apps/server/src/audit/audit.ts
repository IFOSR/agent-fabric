import fs from 'node:fs';
import path from 'node:path';
import type { Db } from '../db/db';
import type { BlobStore, TaskFs } from '../storage/store';
import type { AuditEvent } from '@af/contracts';
import { newId, nowIso, sha256 } from '../util/ids';
import { AfError } from '../util/errors';

export interface AuditQuery {
  type?: string;
  executionId?: string;
  actorId?: string;
  from?: string;
  to?: string;
  limit?: number;
  offset?: number;
}

export class AuditService {
  constructor(
    private readonly db: Db,
    private readonly blobs: BlobStore,
    private readonly taskFs: TaskFs,
  ) {}

  query(taskId: string, query: AuditQuery = {}): { events: AuditEvent[]; total: number } {
    const where: string[] = ['task_id = ?'];
    const params: unknown[] = [taskId];
    if (query.type) {
      where.push('type = ?');
      params.push(query.type);
    }
    if (query.executionId) {
      where.push('execution_id = ?');
      params.push(query.executionId);
    }
    if (query.actorId) {
      where.push('actor_id = ?');
      params.push(query.actorId);
    }
    if (query.from) {
      where.push('occurred_at >= ?');
      params.push(query.from);
    }
    if (query.to) {
      where.push('occurred_at <= ?');
      params.push(query.to);
    }
    const limit = Math.min(Math.max(query.limit ?? 200, 1), 1000);
    const offset = Math.max(query.offset ?? 0, 0);
    return this.db.read((db) => {
      const total = (db.prepare(`SELECT COUNT(*) AS n FROM audit_events WHERE ${where.join(' AND ')}`).get(...params) as { n: number }).n;
      const rows = db
        .prepare(`SELECT * FROM audit_events WHERE ${where.join(' AND ')} ORDER BY seq LIMIT ? OFFSET ?`)
        .all(...params, limit, offset) as any[];
      return { events: rows.map(rowToEvent), total: Number(total) };
    });
  }

  lineage(taskId: string, findingId: string): Record<string, unknown> {
    const finding = this.db.read((db) => db.prepare('SELECT * FROM findings WHERE task_id=? AND id=?').get(taskId, findingId)) as any;
    if (!finding) throw new AfError('NOT_FOUND', 'finding not found');
    const evidenceIds: string[] = JSON.parse(finding.evidence_refs ?? '[]');
    const evidence = evidenceIds.map((id) => {
      const ev = this.db.read((db) => db.prepare('SELECT * FROM evidence WHERE task_id=? AND id=?').get(taskId, id)) as any;
      if (!ev) return { evidenceId: id, missing: true };
      const material = this.db.read((db) => db.prepare('SELECT * FROM artifact_versions WHERE id=?').get(ev.material_version_id)) as any;
      return {
        evidenceId: ev.id,
        locator: JSON.parse(ev.locator),
        quote: ev.quote,
        digest: ev.digest,
        material: material
          ? {
              materialVersionId: material.id,
              name: material.name,
              digest: material.blob_digest,
              size: material.size,
              createdAt: material.created_at,
              meta: JSON.parse(material.meta ?? '{}'),
              url: JSON.parse(material.meta ?? '{}').url ?? null,
            }
          : null,
      };
    });
    const result = finding.result_id
      ? (this.db.read((db) => db.prepare('SELECT * FROM execution_results WHERE id=?').get(finding.result_id)) as any)
      : null;
    const execution = this.db.read((db) => db.prepare('SELECT * FROM executions WHERE id=?').get(finding.execution_id)) as any;
    const reviewEvent = result?.review_record_id
      ? (this.db.read((db) => db.prepare('SELECT * FROM audit_events WHERE record_id=?').get(result.review_record_id)) as any)
      : null;
    const toolCalls = this.db.read((db) =>
      db
        .prepare('SELECT id, tool_name, state, created_at, completed_at, result FROM tool_calls WHERE execution_id=? ORDER BY created_at')
        .all(finding.execution_id),
    ) as any[];
    const reportVersions = this.db.read((db) =>
      db
        .prepare(
          `SELECT av.id, av.version, av.name, av.blob_digest, av.created_at FROM artifact_versions av
            WHERE av.task_id=? AND av.kind='report' ORDER BY av.created_at`,
        )
        .all(taskId),
    ) as any[];
    const archives = this.db.read((db) => db.prepare('SELECT * FROM archives WHERE task_id=? ORDER BY created_at').all(taskId)) as any[];
    return {
      finding: {
        id: finding.id,
        key: finding.key,
        title: finding.title,
        statement: finding.statement,
        state: finding.state,
        createdAt: finding.created_at,
      },
      evidence,
      result: result
        ? {
            id: result.id,
            version: result.version,
            requirementVersion: result.requirement_version,
            reviewState: result.review_state,
            summary: result.summary,
            unresolved: JSON.parse(result.unresolved ?? '[]'),
            createdAt: result.created_at,
          }
        : null,
      execution: execution
        ? {
            id: execution.id,
            role: execution.role,
            status: execution.status,
            generation: execution.generation,
            contextSnapshotId: execution.context_snapshot_id,
            createdAt: execution.created_at,
          }
        : null,
      reviewEvent: reviewEvent ? rowToEvent(reviewEvent) : null,
      toolCalls: toolCalls.map((t) => ({
        id: t.id,
        tool: t.tool_name,
        state: t.state,
        createdAt: t.created_at,
        completedAt: t.completed_at,
        result: t.result ? JSON.parse(t.result) : null,
      })),
      reportVersions: reportVersions.map((v) => ({
        artifactVersionId: v.id,
        version: v.version,
        name: v.name,
        digest: v.blob_digest,
        createdAt: v.created_at,
      })),
      archives,
    };
  }

  archives(taskId: string): any[] {
    return this.db.read((db) => db.prepare('SELECT * FROM archives WHERE task_id=? ORDER BY created_at').all(taskId)) as any[];
  }

  /**
   * Build a verifiable export package: audit JSONL, manifest, evidence index,
   * artifact list and the report files, each with SHA-256 digests.
   */
  async export(taskId: string, userId: string): Promise<{ exportId: string; dir: string; manifestDigest: string; files: Array<{ path: string; sha256: string; size: number }> }> {
    const task = this.db.read((db) => db.prepare('SELECT * FROM tasks WHERE id=?').get(taskId)) as any;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    const exportId = newId('exp');
    const dir = path.join(this.taskFs.exportsDir(taskId), exportId);
    fs.mkdirSync(dir, { recursive: true });

    const audit = this.db.read((db) =>
      (db.prepare('SELECT * FROM audit_events WHERE task_id=? ORDER BY seq').all(taskId) as any[]).map(rowToEvent),
    );
    const findings = this.db.read((db) => db.prepare('SELECT * FROM findings WHERE task_id=? ORDER BY created_at').all(taskId)) as any[];
    const evidence = this.db.read((db) => db.prepare('SELECT * FROM evidence WHERE task_id=? ORDER BY created_at').all(taskId)) as any[];
    const artifacts = this.db.read((db) => db.prepare('SELECT * FROM artifact_versions WHERE task_id=? ORDER BY created_at').all(taskId)) as any[];
    const archives = this.archives(taskId);
    const scenario = this.db.read((db) => db.prepare('SELECT * FROM scenario_snapshots WHERE id=?').get(task.scenario_snapshot_id)) as any;

    const files: Array<{ path: string; sha256: string; size: number }> = [];
    const write = (relPath: string, content: string | Buffer) => {
      const abs = path.join(dir, relPath);
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, content);
      const buf = Buffer.isBuffer(content) ? content : Buffer.from(content);
      files.push({ path: relPath, sha256: sha256(buf), size: buf.length });
    };

    write(
      'audit.jsonl',
      audit.map((event) => JSON.stringify(event)).join('\n') + (audit.length ? '\n' : ''),
    );
    write(
      'findings.json',
      JSON.stringify(
        findings.map((f) => ({
          ...f,
          evidence_refs: JSON.parse(f.evidence_refs ?? '[]'),
        })),
        null,
        2,
      ),
    );
    write(
      'evidence.json',
      JSON.stringify(
        evidence.map((e) => ({
          ...e,
          locator: JSON.parse(e.locator),
        })),
        null,
        2,
      ),
    );
    write(
      'artifacts.json',
      JSON.stringify(
        artifacts.map((a) => ({
          artifactVersionId: a.id,
          artifactId: a.artifact_id,
          name: a.name,
          kind: a.kind,
          version: a.version,
          digest: a.blob_digest,
          size: a.size,
          meta: JSON.parse(a.meta ?? '{}'),
        })),
        null,
        2,
      ),
    );
    write('archives.json', JSON.stringify(archives, null, 2));

    for (const version of artifacts.filter((a) => a.kind === 'report')) {
      if (!this.blobs.has(version.blob_digest)) continue;
      write(path.join('reports', `v${version.version}-${version.id}.md`), this.blobs.read(version.blob_digest));
    }

    const manifest = {
      exportId,
      taskId,
      exportedBy: userId,
      exportedAt: nowIso(),
      scenario: scenario
        ? { snapshotId: scenario.id, scenarioId: scenario.scenario_id, version: scenario.version, digest: scenario.digest }
        : null,
      auditEvents: audit.length,
      findings: findings.length,
      evidence: evidence.length,
      artifactVersions: artifacts.length,
      archives: archives.length,
      files,
    };
    const manifestDigest = sha256(JSON.stringify(files));
    fs.writeFileSync(path.join(dir, 'manifest.json'), JSON.stringify(manifest, null, 2));
    await this.db.write(taskId, 'audit.export', (tx) => {
      tx.audit({
        type: 'audit.exported',
        actor: { type: 'user', id: userId },
        payload: { exportId, manifestDigest, files: files.map((f) => f.path), dir: path.relative(this.taskFs.dataDir, dir) },
      });
    });
    return { exportId, dir, manifestDigest, files };
  }

  readsFor(taskId: string) {
    return {
      task: this.db.read((db) => db.prepare('SELECT * FROM tasks WHERE id=?').get(taskId)),
      events: this.query(taskId, { limit: 1000 }).events,
    };
  }
}

export function rowToEvent(row: any): AuditEvent {
  return {
    recordId: row.record_id,
    taskId: row.task_id,
    seq: row.seq,
    executionId: row.execution_id,
    actor: { type: row.actor_type, id: row.actor_id, role: row.actor_role ?? undefined },
    type: row.type,
    occurredAt: row.occurred_at,
    causationId: row.causation_id,
    payload: JSON.parse(row.payload ?? '{}'),
    payloadRef: row.payload_ref,
  };
}
