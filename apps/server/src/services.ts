import type { AfConfig } from './config';
import { BlobStore, TaskFs } from './storage/store';
import { Db } from './db/db';
import { Hub } from './core/hub';
import { ScenarioRegistry } from './scenarios/loader';
import { AuthService } from './core/auth';
import { PolicyEngine } from './governance/policy';
import { UsageMeter } from './governance/usage';
import { MaterialService } from './core/materials';
import { ContextService } from './core/context';
import { HumanService } from './core/human';
import { reconcileReportReviewStatuses } from './core/report-review';
import { Coordinator } from './core/coordinator';
import { AuditService } from './audit/audit';
import { DeliveryDispatcher } from './dispatch/dispatcher';
import { DockerRuntimeBackend, LocalRuntimeBackend, PiRuntimeManager } from './pi/runtime';
import { ToolRegistry } from './tools/registry';
import { WebService } from './web/service';
import { SettingsService } from './core/settings';
import { log } from './util/log';

/**
 * Composition root. Everything lives in one process; modules talk through
 * TypeScript calls, and only Pi processes use a wire protocol.
 */
export class Services {
  readonly config: AfConfig;
  readonly hub: Hub;
  readonly db: Db;
  readonly blobs: BlobStore;
  readonly taskFs: TaskFs;
  readonly scenarios: ScenarioRegistry;
  readonly auth: AuthService;
  readonly policy: PolicyEngine;
  readonly usage: UsageMeter;
  readonly materials: MaterialService;
  readonly web: WebService;
  readonly settings: SettingsService;
  readonly context: ContextService;
  readonly human: HumanService;
  readonly coordinator: Coordinator;
  readonly audit: AuditService;
  readonly runtime: PiRuntimeManager;
  readonly dispatcher: DeliveryDispatcher;
  readonly tools: ToolRegistry;
  private queueTimer?: NodeJS.Timeout;
  private lifecycleTimer?: NodeJS.Timeout;

  constructor(config: AfConfig) {
    this.config = config;
    this.hub = new Hub();
    this.db = new Db(`${config.dataDirAbs}/db/af.sqlite`, this.hub);
    this.blobs = new BlobStore(config.dataDirAbs);
    this.taskFs = new TaskFs(config.dataDirAbs);
    this.scenarios = new ScenarioRegistry(config.scenarioDirAbs);
    this.auth = new AuthService(config, this.db);
    this.policy = new PolicyEngine(config, this.db);
    this.usage = new UsageMeter(this.db, this.policy);
    this.materials = new MaterialService(this.db, this.blobs, this.taskFs, config.materials.maxFileBytes);
    this.web = new WebService(config, this.db, this.blobs, this.materials);
    this.settings = new SettingsService(config, this.db, this.scenarios);
    this.context = new ContextService(this.db, this.blobs, this.taskFs);
    this.human = new HumanService(this.db);
    this.coordinator = new Coordinator(this);
    this.audit = new AuditService(this.db, this.blobs, this.taskFs);
    if (!process.env.AF_WORKER_USER) process.env.AF_WORKER_USER = config.runtime.workerUser;
    this.runtime = new PiRuntimeManager({
      host: this.coordinator,
      backend: config.runtime.backend === 'docker' ? new DockerRuntimeBackend(config.runtime) : new LocalRuntimeBackend(),
      startupTimeoutMs: config.pi.startupTimeoutMs,
      stopGraceMs: config.pi.stopGraceMs,
      inactivityTimeoutSeconds: config.policies.limits.inactivityTimeoutSeconds,
    });
    this.dispatcher = new DeliveryDispatcher(this.db, this.hub, this.runtime);
    this.tools = new ToolRegistry(this);

    this.scenarios.get();
    log.info('af.services.ready', {
      scenario: this.scenarios.get().id,
      scenarioVersion: this.scenarios.get().version,
      scenarioDigest: this.scenarios.get().digest,
      piMode: config.pi.mode,
      runtimeBackend: config.runtime.backend,
    });
  }

  start(): void {
    this.dispatcher.start();
    this.queueTimer = setInterval(() => { void this.coordinator.drainExecutionQueue().catch((err) => log.error('execution.queue.failed', { error: String(err) })); }, 500);
    this.queueTimer.unref?.();
    // The deterministic fake-Pi replay is driven by its script; lifecycle
    // reminders would alter recorded flows. Real deployments get the sweep.
    if (this.config.pi.mode === 'real') {
      this.lifecycleTimer = setInterval(() => {
        void this.coordinator.sweepLifecycle().catch((err) => log.error('lifecycle.sweep.failed', { error: String(err) }));
      }, 5000);
      this.lifecycleTimer.unref?.();
    }
  }

  async shutdown(): Promise<void> {
    clearInterval(this.queueTimer);
    clearInterval(this.lifecycleTimer);
    await this.coordinator.stopExecutionQueue();
    await this.dispatcher.stop();
    await this.runtime.releaseAll();
    this.db.close();
  }

  /** Startup sweep: any execution the previous process thought it owned is now suspect. */
  async recoverOnBoot(): Promise<void> {
    const stale = this.db.read((db) =>
      db
        .prepare(
          `SELECT e.id, e.task_id, e.role, e.run_state FROM executions e
             JOIN tasks t ON t.id = e.task_id
            WHERE e.status IN ('STARTING','ACTIVE','SUBMITTED')
              AND e.cleanup_state != 'RELEASED'
              AND t.status != 'CREATED'`,
        )
        .all(),
    ) as Array<{ id: string; task_id: string; role: string; run_state: string }>;
    for (const row of stale) {
      await this.db.write(row.task_id, 'boot.recover', (tx) => {
        tx.db.prepare('DELETE FROM execution_queue WHERE execution_id=?').run(row.id);
        tx.db.prepare("UPDATE executions SET status='UNKNOWN', cleanup_state='RELEASED', updated_at=? WHERE id=?").run(new Date().toISOString(), row.id);
        tx.audit({
          type: 'execution.unknown',
          executionId: row.id,
          actor: { type: 'af', id: 'af-core' },
          payload: { reason: 'AF restarted; execution outcome needs verification' },
        });
        if (row.role === 'main' && row.run_state === 'RUNNING') {
          // An idle main session that lost its process can be recovered on the
          // next message; only a restart during active work needs attention.
          tx.db
            .prepare("UPDATE tasks SET status='NEEDS_ATTENTION', updated_at=? WHERE id=? AND status='ACTIVE'")
            .run(new Date().toISOString(), row.task_id);
          tx.audit({
            type: 'task.needs_attention',
            actor: { type: 'af', id: 'af-core' },
            payload: { reason: 'AF restarted while the main execution was actively running', executionId: row.id },
          });
        }
      });
    }
    // Questions survive restarts; approvals stay bound to the original action.
    const pending = this.db.read((db) =>
      db
        .prepare(
          `SELECT r.id, r.task_id, r.execution_id, r.kind FROM human_requests r
             JOIN tasks t ON t.id = r.task_id
            WHERE r.status='PENDING' AND t.status NOT IN ('CREATED','STOPPED','STOPPING','DELIVERED')`,
        )
        .all(),
    ) as Array<{ id: string; task_id: string; execution_id: string; kind: string }>;
    for (const row of pending) {
      await this.db.write(row.task_id, 'boot.request', (tx) => {
        if (row.kind === 'question') {
          tx.db.prepare("UPDATE human_requests SET pi_dialog_id=NULL, meta=json_set(meta, '$.resumeAfterRestart', json('true')) WHERE id=?").run(row.id);
        } else {
          tx.db.prepare("UPDATE human_requests SET status='STALE', delivery_state='FAILED' WHERE id=? AND status='PENDING'").run(row.id);
          tx.audit({ type: 'request.stale', executionId: row.execution_id, actor: { type: 'af', id: 'af-core' }, payload: { requestId: row.id, reason: 'AF restarted; approval must be revalidated' } });
        }
      });
    }
    await reconcileReportReviewStatuses(this.db);
  }
}
