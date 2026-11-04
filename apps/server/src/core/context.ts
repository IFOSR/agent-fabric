import fs from 'node:fs';
import path from 'node:path';
import type { Db } from '../db/db';
import type { BlobStore, TaskFs } from '../storage/store';
import { newId, nowIso, sha256, canonicalJson } from '../util/ids';
import { AfError } from '../util/errors';

export interface FactRow {
  id: string;
  task_id: string;
  key: string;
  version: number;
  value: string;
  source_refs: string;
  status: string;
  committed_by: string;
  created_at: string;
}

export interface BriefMaterial {
  materialVersionId: string;
  artifactId: string;
  name: string;
  mime: string;
  digest: string;
  scope?: string;
}

export interface ContextBrief {
  taskId: string;
  executionId: string;
  scenarioSnapshotId: string;
  requirementVersion: number;
  contextVersion: number;
  goal: string;
  confirmedFacts: Array<{ key: string; version: number; value: string; sourceRefs: string[] }>;
  materials: BriefMaterial[];
  acceptedResults: Array<{ executionId: string; resultId: string; summary: string; findings: string[] }>;
  expectedOutput: string;
  acceptance: string[];
  allowedTools: string[];
  unresolved: string[];
}

export interface PreparedBrief {
  brief: ContextBrief;
  json: string;
  markdown: string;
  digest: string;
  relPath: string;
  absPath: string;
}

export class ContextService {
  constructor(
    private readonly db: Db,
    private readonly blobs: BlobStore,
    private readonly taskFs: TaskFs,
  ) {}

  latestFacts(taskId: string): FactRow[] {
    return this.db.read((db) => {
      const rows = db
        .prepare(
          `SELECT ce.* FROM context_entries ce
             JOIN (SELECT key, MAX(version) AS mv FROM context_entries WHERE task_id = ? GROUP BY key) latest
               ON ce.key = latest.key AND ce.version = latest.mv
            WHERE ce.task_id = ?
            ORDER BY ce.key`,
        )
        .all(taskId, taskId) as FactRow[];
      return rows;
    });
  }

  history(taskId: string, key?: string): FactRow[] {
    return this.db.read((db) => {
      const sql = key
        ? 'SELECT * FROM context_entries WHERE task_id = ? AND key = ? ORDER BY version'
        : 'SELECT * FROM context_entries WHERE task_id = ? ORDER BY created_at, version';
      return (key ? db.prepare(sql).all(taskId, key) : db.prepare(sql).all(taskId)) as FactRow[];
    });
  }

  /** Commit a confirmed fact. Serialized by the write queue; stale base versions are rejected. */
  async commitFact(input: {
    taskId: string;
    executionId: string | null;
    actorId: string;
    key: string;
    value: string;
    sourceRefs: string[];
    baseContextVersion?: number;
    status?: 'CONFIRMED' | 'SUGGESTED';
  }): Promise<{ entryId: string; version: number; contextVersion: number }> {
    const { result } = await this.db.write(input.taskId, 'context.commit', (tx) => {
      const task = tx.db.prepare('SELECT context_version, status FROM tasks WHERE id = ?').get(input.taskId) as
        | { context_version: number; status: string }
        | undefined;
      if (!task) throw new AfError('NOT_FOUND', 'task not found');
      if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task is stopped');
      if (input.baseContextVersion !== undefined && input.baseContextVersion !== task.context_version) {
        throw new AfError('VERSION_CONFLICT', `context version conflict: expected ${input.baseContextVersion}, current ${task.context_version}`, {
          current: task.context_version,
        });
      }
      const latest = tx.db
        .prepare('SELECT MAX(version) AS v FROM context_entries WHERE task_id = ? AND key = ?')
        .get(input.taskId, input.key) as { v: number | null };
      const version = (latest.v ?? 0) + 1;
      const entryId = newId('fact');
      tx.db
        .prepare(
          `INSERT INTO context_entries (id, task_id, key, version, value, source_refs, status, committed_by, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        )
        .run(
          entryId,
          input.taskId,
          input.key,
          version,
          input.value,
          JSON.stringify(input.sourceRefs),
          input.status ?? 'CONFIRMED',
          input.actorId,
          nowIso(),
        );
      const contextVersion = task.context_version + 1;
      tx.db.prepare('UPDATE tasks SET context_version = ?, updated_at = ? WHERE id = ?').run(contextVersion, nowIso(), input.taskId);
      tx.audit({
        type: 'context.committed',
        executionId: input.executionId,
        actor: input.executionId ? { type: 'agent', id: input.executionId } : { type: 'af', id: 'af-core' },
        payload: { entryId, key: input.key, version, value: input.value, sourceRefs: input.sourceRefs },
      });
      return { entryId, version, contextVersion };
    });
    return result;
  }

  /**
   * Build an immutable ContextBrief for a delegation (or the main session).
   * The caller persists the ContextSnapshot inside the same transaction that
   * creates the execution.
   */
  prepareBrief(input: {
    taskId: string;
    executionId: string;
    goal: string;
    requirementVersion: number;
    materialVersionIds: string[] | 'all';
    expectedOutput: string;
    acceptance: string[];
    allowedTools: string[];
    unresolved?: string[];
  }): PreparedBrief {
    const task = this.db.read((db) => db.prepare('SELECT * FROM tasks WHERE id = ?').get(input.taskId)) as
      | { scenario_snapshot_id: string; context_version: number }
      | undefined;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    const facts = this.latestFacts(input.taskId);
    const materials = this.db.read((db) => {
      const all = db
        .prepare(
          `SELECT av.id AS materialVersionId, av.artifact_id AS artifactId, av.name, av.mime, av.blob_digest AS digest
             FROM artifact_versions av
            WHERE av.task_id = ? AND av.kind = 'material'
            ORDER BY av.created_at`,
        )
        .all(input.taskId) as BriefMaterial[];
      if (input.materialVersionIds === 'all') return all;
      const wanted = new Set(input.materialVersionIds);
      return all.filter((m) => wanted.has(m.materialVersionId));
    });
    if (input.materialVersionIds !== 'all') {
      const found = new Set(materials.map((m) => m.materialVersionId));
      for (const id of input.materialVersionIds) {
        if (!found.has(id)) throw new AfError('INVALID_INPUT', `material version ${id} does not belong to this task`);
      }
    }
    const acceptedResults = this.db.read((db) =>
      db
        .prepare(
          `SELECT r.execution_id AS executionId, r.id AS resultId, r.summary, r.findings
             FROM execution_results r
             JOIN executions e ON e.id = r.execution_id
            WHERE r.task_id = ? AND r.review_state = 'ACCEPTED'
            ORDER BY r.created_at`,
        )
        .all(input.taskId)
        .map((row: any) => ({
          executionId: row.executionId,
          resultId: row.resultId,
          summary: row.summary,
          findings: JSON.parse(row.findings ?? '[]'),
        })),
    );

    const brief: ContextBrief = {
      taskId: input.taskId,
      executionId: input.executionId,
      scenarioSnapshotId: task.scenario_snapshot_id,
      requirementVersion: input.requirementVersion,
      contextVersion: task.context_version,
      goal: input.goal,
      confirmedFacts: facts.map((f) => ({ key: f.key, version: f.version, value: f.value, sourceRefs: JSON.parse(f.source_refs) })),
      materials,
      acceptedResults,
      expectedOutput: input.expectedOutput,
      acceptance: input.acceptance,
      allowedTools: input.allowedTools,
      unresolved: input.unresolved ?? [],
    };
    const json = JSON.stringify(brief, null, 2);
    const markdown = renderBriefMarkdown(brief);
    const digest = sha256(canonicalJson(brief));
    this.blobs.putText(json);
    const dir = path.join(this.taskFs.taskDir(input.taskId), 'snapshots');
    fs.mkdirSync(dir, { recursive: true });
    const absPath = path.join(dir, `brief-${input.executionId}.json`);
    fs.writeFileSync(absPath, json);
    fs.writeFileSync(path.join(dir, `brief-${input.executionId}.md`), markdown);
    const relPath = path.relative(this.taskFs.dataDir, absPath);
    return { brief, json, markdown, digest, relPath, absPath };
  }

  /** Persist the brief reference in the task snapshot table (inside a transaction). */
  recordSnapshot(tx: any, input: { taskId: string; executionId: string; prepared: PreparedBrief }): string {
    const id = newId('ctx');
    tx.db
      .prepare(
        `INSERT INTO context_snapshots (id, task_id, execution_id, context_version, requirement_version, brief, digest, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        id,
        input.taskId,
        input.executionId,
        input.prepared.brief.contextVersion,
        input.prepared.brief.requirementVersion,
        input.prepared.json,
        input.prepared.digest,
        nowIso(),
      );
    return id;
  }

  /** Context view consumed by af.context_read. */
  readForExecution(executionId: string): {
    facts: Array<{ key: string; version: number; value: string; sourceRefs: string[] }>;
    materials: BriefMaterial[];
    acceptedResults: Array<{ executionId: string; resultId: string; summary: string }>;
    contextVersion: number;
  } {
    const exec = this.db.read((db) => db.prepare('SELECT task_id, context_snapshot_id FROM executions WHERE id = ?').get(executionId)) as
      | { task_id: string; context_snapshot_id: string | null }
      | undefined;
    if (!exec) throw new AfError('NOT_FOUND', 'execution not found');
    const snapshot = exec.context_snapshot_id
      ? (this.db.read((db) => db.prepare('SELECT brief FROM context_snapshots WHERE id = ?').get(exec.context_snapshot_id)) as
          | { brief: string }
          | undefined)
      : undefined;
    const task = this.db.read((db) => db.prepare('SELECT context_version FROM tasks WHERE id = ?').get(exec.task_id)) as {
      context_version: number;
    };
    const facts = this.latestFacts(exec.task_id).map((f) => ({
      key: f.key,
      version: f.version,
      value: f.value,
      sourceRefs: JSON.parse(f.source_refs) as string[],
    }));
    const materials = this.db.read((db) =>
      db
        .prepare(
          `SELECT av.id AS materialVersionId, av.artifact_id AS artifactId, av.name, av.mime, av.blob_digest AS digest
             FROM artifact_versions av WHERE av.task_id = ? AND av.kind = 'material' ORDER BY av.created_at`,
        )
        .all(exec.task_id),
    ) as BriefMaterial[];
    const acceptedResults = this.db.read((db) =>
      db
        .prepare(
          `SELECT execution_id AS executionId, id AS resultId, summary FROM execution_results
            WHERE task_id = ? AND review_state = 'ACCEPTED' ORDER BY created_at`,
        )
        .all(exec.task_id),
    ) as Array<{ executionId: string; resultId: string; summary: string }>;
    return {
      facts,
      materials,
      acceptedResults,
      contextVersion: task.context_version,
      // snapshot references stay queryable via /api/tasks/:id/context
      ...(snapshot ? { snapshotDigest: sha256(snapshot.brief) } : {}),
    } as any;
  }
}

export function renderBriefMarkdown(brief: ContextBrief): string {
  const lines: string[] = [];
  lines.push(`# 任务说明：${brief.goal}`);
  lines.push('');
  lines.push(`- taskId: \`${brief.taskId}\``);
  lines.push(`- executionId: \`${brief.executionId}\``);
  lines.push(`- requirementVersion: ${brief.requirementVersion}`);
  lines.push(`- contextVersion: ${brief.contextVersion}`);
  lines.push('');
  lines.push('## 已确认事实（来自用户或主 Agent，必须遵守）');
  if (brief.confirmedFacts.length === 0) lines.push('- 暂无');
  for (const fact of brief.confirmedFacts) {
    lines.push(`- ${fact.key}: ${fact.value} (v${fact.version}, 来源: ${fact.sourceRefs.join(', ') || 'n/a'})`);
  }
  lines.push('');
  lines.push('## 可用材料（只读，只能引用下列 materialVersionId）');
  if (brief.materials.length === 0) lines.push('- 暂无');
  for (const m of brief.materials) {
    lines.push(`- ${m.name} — materialVersionId=\`${m.materialVersionId}\` digest=${m.digest.slice(0, 12)}`);
  }
  lines.push('');
  lines.push('## 已验收的其它结果');
  if (brief.acceptedResults.length === 0) lines.push('- 暂无');
  for (const r of brief.acceptedResults) {
    lines.push(`- ${r.executionId}: ${r.summary}`);
  }
  lines.push('');
  lines.push('## 期望输出');
  lines.push(brief.expectedOutput || '按角色说明提交结构化结果与来源。');
  lines.push('');
  lines.push('## 验收要求');
  if (brief.acceptance.length === 0) lines.push('- 关键结论必须引用 evidenceId；缺失信息必须列出');
  for (const item of brief.acceptance) lines.push(`- ${item}`);
  lines.push('');
  lines.push('## 允许使用的工具');
  lines.push(brief.allowedTools.map((t) => `\`${t}\``).join(', '));
  if (brief.unresolved.length > 0) {
    lines.push('');
    lines.push('## 未解决问题');
    for (const item of brief.unresolved) lines.push(`- ${item}`);
  }
  return lines.join('\n');
}
