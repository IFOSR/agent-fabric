import fs from 'node:fs';
import path from 'node:path';
import YAML from 'yaml';
import { z } from 'zod';
import { PERMISSIONS } from '@af/contracts';

const PermissionSchema = z.enum(PERMISSIONS);

const UserSchema = z.object({
  id: z.string().min(1),
  name: z.string().min(1),
  /** project-level permissions, e.g. task creation or global audit view */
  permissions: z.array(z.string()).default([]),
});

// Legacy numeric quotas are accepted on input but cannot silently restore removed caps.
const RemovedQuota = z.preprocess(() => null, z.null()).default(null);
const LimitsSchema = z.object({
  maxParallelChildren: z.number().int().positive().default(10),
  executionTimeoutSeconds: RemovedQuota,
  requestTimeoutSeconds: RemovedQuota,
  maxToolCallsPerExecution: RemovedQuota,
  maxModelCallsPerTask: RemovedQuota,
  maxModelTokensPerTask: RemovedQuota,
  maxToolCallsPerTask: RemovedQuota,
  inactivityTimeoutSeconds: z.number().int().positive().default(1800),
  approvalTimeoutSeconds: z.number().int().positive().default(86400),
});

const ConfigSchema = z.object({
  projectId: z.string().default('af-local'),
  dataDir: z.string().default('var'),
  http: z
    .object({
      host: z.string().default('0.0.0.0'),
      port: z.number().int().nonnegative().default(8787),
      internalPort: z.number().int().nonnegative().default(8788),
      internalHost: z.string().default('127.0.0.1'),
    })
    .default({}),
  auth: z
    .object({
      sessionSecret: z.string().min(8).default('dev-only-session-secret-change-me'),
      sessionTtlSeconds: z.number().int().positive().default(12 * 3600),
      /** trusted office-entry login endpoint used by the demo workbench */
      allowDevLogin: z.boolean().default(true),
      executionTokenTtlSeconds: z.number().int().positive().default(6 * 3600),
    })
    .default({}),
  users: z.array(UserSchema).min(1),
  policies: z.object({
    grantCreatorPermissions: z.array(PermissionSchema).default(['view', 'operate', 'answer', 'approve', 'stop', 'audit', 'export']),
    defaultTaskAccess: z
      .array(z.object({ subjectId: z.string(), permissions: z.array(PermissionSchema) }))
      .default([]),
    roleTools: z.record(z.array(z.string())),
    approvalRequired: z.array(z.string()).default(['af.archive_report']),
    limits: LimitsSchema.default({}),
    retentionDays: z.number().int().positive().default(90),
    /** limits enforced on top of scenario limits; the stricter value wins */
    requireCreatorApprover: z.boolean().default(false),
  }),
  scenario: z.object({
    dir: z.string().default('scenarios/bank-credit-research'),
  }),
  web: z
    .object({
      searchTimeoutMs: z.number().int().positive().default(25_000),
      fetchTimeoutMs: z.number().int().positive().default(120_000),
      maxBytes: z.number().int().positive().default(32 * 1024 * 1024),
      maxPdfBytes: z.number().int().positive().default(128 * 1024 * 1024),
      cacheTtlSeconds: z.number().int().nonnegative().default(86400),
      maxResults: z.number().int().positive().max(50).default(10),
      maxFetchChars: z.number().int().positive().default(120_000),
      maxSearchesPerExecution: RemovedQuota,
      maxFetchesPerExecution: RemovedQuota,
      maxSearchesPerTask: RemovedQuota,
      maxFetchesPerTask: RemovedQuota,
    })
    .default({}),
  materials: z.object({ maxFileBytes: z.number().int().positive().default(128 * 1024 * 1024) }).default({}),
  model: z
    .object({
      profiles: z
        .record(
          z.object({
            provider: z.string(),
            name: z.string(),
            maxTokens: z.number().int().positive().default(8192),
          }),
        )
        .default({}),
    })
    .default({}),
  pi: z
    .object({
      /** simulated = deterministic recorded agent over the same JSONL RPC protocol */
      mode: z.enum(['simulated', 'real']).default('simulated'),
      command: z.string().default('pi'),
      fakePiScript: z.string().default('packages/fake-pi/index.mjs'),
      extensionPath: z.string().default('packages/pi-extension/src/index.ts'),
      containerExtensionPath: z.string().default('/opt/af/pi-extension.js'),
      /** env var names forwarded to Pi containers when running real models */
      passthroughEnv: z.array(z.string()).default([]),
      simulatedRoles: z.record(z.string()).default({}),
      startupTimeoutMs: z.number().int().positive().default(30_000),
      stopGraceMs: z.number().int().positive().default(5_000),
    })
    .default({}),
  runtime: z
    .object({
      backend: z.enum(['local', 'docker']).default('local'),
      dockerMemory: z.string().regex(/^\d+[mg]$/i).default('2g'),
      dockerCpus: z.number().positive().default(2),
      dockerTmpfsMiB: z.number().int().positive().default(256),
      dockerImage: z.string().default('af-pi:local'),
      dockerNetwork: z.string().default('af-internal'),
      hostGateway: z.string().default('host.docker.internal'),
      /** hostname workers use to reach AF's internal API */
      afHost: z.string().default('host.docker.internal'),
      workerUser: z.string().default('1000:1000'),
    })
    .default({}),
});

export type AfConfig = z.infer<typeof ConfigSchema> & {
  repoRoot: string;
  dataDirAbs: string;
  scenarioDirAbs: string;
};

export function findRepoRoot(start: string): string {
  let dir = start;
  for (let i = 0; i < 8; i++) {
    if (fs.existsSync(path.join(dir, 'pnpm-workspace.yaml'))) return dir;
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return process.cwd();
}

export function loadConfig(opts?: { repoRoot?: string; configPath?: string; overrides?: Partial<z.input<typeof ConfigSchema>> }): AfConfig {
  const repoRoot = opts?.repoRoot ?? findRepoRoot(__dirname);
  const configPath = opts?.configPath ?? process.env.AF_CONFIG ?? path.join(repoRoot, 'deploy', 'af.config.yaml');
  let fileConfig: unknown = {};
  if (fs.existsSync(configPath)) {
    fileConfig = YAML.parse(fs.readFileSync(configPath, 'utf8')) ?? {};
  }
  const envOverrides: Record<string, unknown> = {};
  if (process.env.AF_DATA_DIR) envOverrides.dataDir = process.env.AF_DATA_DIR;
  if (process.env.AF_PI_MODE) envOverrides.pi = { ...(fileConfig as any)?.pi, mode: process.env.AF_PI_MODE };
  if (process.env.AF_SESSION_SECRET) {
    envOverrides.auth = { ...(fileConfig as any)?.auth, sessionSecret: process.env.AF_SESSION_SECRET };
  }
  if (process.env.AF_RUNTIME_BACKEND || process.env.AF_RUNTIME_AF_HOST) {
    envOverrides.runtime = {
      ...(fileConfig as any)?.runtime,
      ...(process.env.AF_RUNTIME_BACKEND ? { backend: process.env.AF_RUNTIME_BACKEND } : {}),
      ...(process.env.AF_RUNTIME_AF_HOST ? { afHost: process.env.AF_RUNTIME_AF_HOST } : {}),
    };
  }
  if (process.env.AF_SCENARIO_DIR) {
    envOverrides.scenario = { ...(fileConfig as any)?.scenario, dir: process.env.AF_SCENARIO_DIR };
  }
  if (process.env.AF_INTERNAL_HOST || process.env.AF_HTTP_PORT || process.env.AF_INTERNAL_PORT) {
    envOverrides.http = {
      ...(fileConfig as any)?.http,
      ...(process.env.AF_INTERNAL_HOST ? { internalHost: process.env.AF_INTERNAL_HOST } : {}),
      ...(process.env.AF_HTTP_PORT ? { port: Number(process.env.AF_HTTP_PORT) } : {}),
      ...(process.env.AF_INTERNAL_PORT ? { internalPort: Number(process.env.AF_INTERNAL_PORT) } : {}),
    };
  }
  const merged = deepMerge(deepMerge(fileConfig as object, envOverrides), opts?.overrides ?? {});
  const parsed = ConfigSchema.safeParse(merged);
  if (!parsed.success) {
    throw new Error(`invalid AF config (${configPath}): ${parsed.error.issues.map((i) => `${i.path.join('.')}: ${i.message}`).join('; ')}`);
  }
  const config = parsed.data;
  const dataDirAbs = path.resolve(repoRoot, config.dataDir);
  const scenarioDirAbs = path.resolve(repoRoot, config.scenario.dir);
  return { ...config, repoRoot, dataDirAbs, scenarioDirAbs };
}

function deepMerge<T extends object>(base: T, patch: object): T {
  const out: Record<string, unknown> = { ...(base as Record<string, unknown>) };
  for (const [key, value] of Object.entries(patch)) {
    if (value === undefined) continue;
    const existing = out[key];
    if (isPlainObject(existing) && isPlainObject(value)) {
      out[key] = deepMerge(existing, value);
    } else {
      out[key] = value;
    }
  }
  return out as T;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

export function userById(config: AfConfig, userId: string) {
  return config.users.find((u) => u.id === userId);
}
