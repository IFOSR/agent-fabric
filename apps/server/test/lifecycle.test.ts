import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { loadConfig } from '../src/config';
import { Services } from '../src/services';

const dirs: string[] = [];

afterEach(() => {
  for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

function makeServices(): { services: Services; dir: string } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'af-lifecycle-'));
  dirs.push(dir);
  const repoRoot = path.resolve(__dirname, '../../..');
  const config = loadConfig({
    repoRoot,
    overrides: {
      dataDir: dir,
      http: { host: '127.0.0.1', port: 0, internalPort: 0 },
      auth: { allowDevLogin: true },
      scenario: { dir: 'scenarios/bank-credit' },
      pi: { mode: 'simulated' },
    } as any,
  });
  return { services: new Services(config), dir };
}

function seedStalledChild(services: Services, idleMs: number, cleanupState = 'PRESENT'): { taskId: string; childId: string } {
  const db = services.db;
  const now = new Date().toISOString();
  const idleAt = new Date(Date.now() - idleMs).toISOString();
  const taskId = 'task_lifecycle';
  const childId = 'exec_stalled_child';
  db.raw
    .prepare(
      `INSERT INTO tasks (id, title, goal, owner_id, status, scenario_id, scenario_snapshot_id, policy_snapshot_id,
        requirement_version, context_version, plan_version, event_seq, stop_epoch, created_at, updated_at)
       VALUES (?, 'lifecycle', 'goal', 'user_manager', 'ACTIVE', 'bank-credit', 'snap', 'pol', 1, 0, 1, 0, 0, ?, ?)`,
    )
    .run(taskId, now, now);
  db.raw
    .prepare(
      "INSERT INTO agent_sessions (id, task_id, role, pi_session_id, session_rel_dir, execution_id, created_at) VALUES (?, ?, 'main', NULL, 'sessions/main', NULL, ?)",
    )
    .run('sess_main', taskId, now);
  db.raw
    .prepare(
      "INSERT INTO executions (id, task_id, session_id, plan_node_id, role, status, run_state, cleanup_state, generation, created_at, updated_at) VALUES (?, ?, ?, NULL, 'main', 'ACTIVE', 'IDLE', 'PRESENT', 1, ?, ?)",
    )
    .run('exec_main', taskId, 'sess_main', now, now);
  db.raw
    .prepare(
      "INSERT INTO agent_sessions (id, task_id, role, pi_session_id, session_rel_dir, execution_id, created_at) VALUES (?, ?, 'risk-analyst', NULL, 'sessions/child', NULL, ?)",
    )
    .run('sess_child', taskId, now);
  db.raw
    .prepare(
      "INSERT INTO plan_versions (id, task_id, version, digest, created_by, created_at) VALUES ('plan_lifecycle', ?, 1, NULL, 'main', ?)",
    )
    .run(taskId, now);
  db.raw
    .prepare(
      `INSERT INTO plan_nodes (id, task_id, plan_version, node_id, title, assignee, status, deps, requirement_version, execution_id, updated_at)
       VALUES ('node_lifecycle', ?, 1, 'risk2025', '风险分析', 'risk-analyst', 'RUNNING', '[]', 1, ?, ?)`,
    )
    .run(taskId, childId, idleAt);
  db.raw
    .prepare(
      "INSERT INTO executions (id, task_id, session_id, plan_node_id, role, status, run_state, cleanup_state, generation, created_at, updated_at) VALUES (?, ?, ?, 'risk2025', 'risk-analyst', 'ACTIVE', 'IDLE', 'PRESENT', 1, ?, ?)",
    )
    .run(childId, taskId, 'sess_child', idleAt, idleAt);
  db.raw.prepare('UPDATE executions SET cleanup_state=? WHERE id=?').run(cleanupState, childId);
  return { taskId, childId };
}

describe('lifecycle sweep', () => {
  it('wakes a stalled child once, then marks it incomplete and notifies the main agent', async () => {
    const { services } = makeServices();
    try {
      const { taskId, childId } = seedStalledChild(services, 11_000);

      await services.coordinator.sweepLifecycle();
      const wake = services.db.read((db) =>
        db.prepare("SELECT id FROM deliveries WHERE dedupe_key=?").get(`continuation:${childId}`),
      ) as { id: string } | undefined;
      expect(wake).toBeTruthy();

      services.db.raw.prepare("UPDATE executions SET updated_at=? WHERE id=?").run(
        new Date(Date.now() - 61_000).toISOString(),
        childId,
      );
      await services.coordinator.sweepLifecycle();

      const execution = services.db.read((db) =>
        db.prepare("SELECT status, cleanup_state FROM executions WHERE id=?").get(childId),
      ) as { status: string; cleanup_state: string };
      expect(execution.status).toBe('FAILED');
      expect(execution.cleanup_state).toBe('RELEASED');
      const node = services.db.read((db) =>
        db.prepare("SELECT status FROM plan_nodes WHERE task_id=? AND node_id=?").get(taskId, 'risk2025'),
      ) as { status: string };
      expect(node.status).toBe('FAILED');

      const incomplete = services.db.read((db) =>
        db
          .prepare("SELECT payload FROM audit_events WHERE task_id=? AND type='execution.incomplete' ORDER BY seq DESC LIMIT 1")
          .get(taskId),
      ) as { payload: string } | undefined;
      expect(incomplete).toBeTruthy();
      expect(JSON.parse(incomplete!.payload).reason).toContain('without submitting');

      const reminder = services.db.read((db) =>
        db
          .prepare("SELECT payload FROM deliveries WHERE task_id=? AND kind='anomaly' AND execution_id='exec_main' LIMIT 1")
          .get(taskId),
      ) as { payload: string } | undefined;
      expect(reminder).toBeTruthy();
      expect(JSON.parse(reminder!.payload).message).toContain('未提交结果');
    } finally {
      await services.shutdown();
    }
  });

  it('marks an already-released active child incomplete without a useless wake', async () => {
    const { services } = makeServices();
    try {
      const { taskId, childId } = seedStalledChild(services, 11_000, 'RELEASED');
      await services.coordinator.sweepLifecycle();

      const wake = services.db.read((db) =>
        db.prepare("SELECT id FROM deliveries WHERE dedupe_key=?").get(`continuation:${childId}`),
      );
      expect(wake).toBeUndefined();

      const execution = services.db.read((db) =>
        db.prepare("SELECT status, cleanup_state FROM executions WHERE id=?").get(childId),
      ) as { status: string; cleanup_state: string };
      expect(execution.status).toBe('FAILED');
      expect(execution.cleanup_state).toBe('RELEASED');
      const node = services.db.read((db) =>
        db.prepare("SELECT status FROM plan_nodes WHERE task_id=? AND node_id=?").get(taskId, 'risk2025'),
      ) as { status: string };
      expect(node.status).toBe('FAILED');
      const reminder = services.db.read((db) =>
        db
          .prepare("SELECT payload FROM deliveries WHERE task_id=? AND kind='anomaly' AND execution_id='exec_main' LIMIT 1")
          .get(taskId),
      ) as { payload: string } | undefined;
      expect(reminder).toBeTruthy();
      expect(JSON.parse(reminder!.payload).message).toContain('未提交结果');
    } finally {
      await services.shutdown();
    }
  });
});
