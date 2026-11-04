import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import YAML from 'yaml';
import {
  MAIN_ROLE,
  ScenarioManifestSchema,
  type ScenarioManifest,
  type ScenarioSnapshotInfo,
} from '@af/contracts';
import { sha256 } from '../util/ids';
import { AfError } from '../util/errors';
import { resolveInside } from '../storage/store';

export interface ScenarioBundle {
  id: string;
  version: string;
  digest: string;
  sourceDir: string;
  manifest: ScenarioManifest;
  files: Map<string, Buffer>;
  manifestText: string;
}

const MAX_FILE_BYTES = 4 * 1024 * 1024;
const MAX_TOTAL_BYTES = 32 * 1024 * 1024;

export class ScenarioRegistry {
  private bundle: ScenarioBundle | null = null;

  constructor(private readonly scenarioDir: string) {}

  get sourceDir(): string {
    return this.scenarioDir;
  }

  get(): ScenarioBundle {
    if (!this.bundle) this.bundle = loadScenarioBundle(this.scenarioDir);
    return this.bundle;
  }

  /** Re-read from disk. Used by tests / admin reload. */
  reload(): ScenarioBundle {
    this.bundle = loadScenarioBundle(this.scenarioDir);
    return this.bundle;
  }

  /**
   * Materialize the scenario snapshot inside the task's persistent directory.
   * Files come from the in-memory bundle, so the task always sees exactly the
   * bytes that produced the digest recorded in the database.
   */
  materialize(taskId: string, taskDir: string): { snapshotId: string; relDir: string; digest: string; bundle: ScenarioBundle } {
    const bundle = this.get();
    const snapshotId = `scn_${bundle.digest.slice(0, 16)}`;
    const relDir = path.join('tasks', taskId, 'snapshots', snapshotId);
    const absDir = path.join(taskDir, 'snapshots', snapshotId);
    fs.mkdirSync(absDir, { recursive: true });
    for (const [rel, buf] of bundle.files) {
      const abs = path.join(absDir, rel);
      if (!resolveInside(absDir, abs) && abs !== absDir) {
        throw new AfError('FORBIDDEN', `scenario file escapes snapshot: ${rel}`);
      }
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      if (fs.existsSync(abs)) {
        if (sha256(fs.readFileSync(abs)) !== sha256(buf)) {
          throw new AfError('INTEGRITY', `scenario snapshot file failed integrity check: ${rel}`);
        }
      } else {
        fs.writeFileSync(abs, buf);
      }
    }
    return { snapshotId, relDir, digest: bundle.digest, bundle };
  }

  rolePrompt(snapshotDirAbs: string, role: string): string {
    const bundle = this.get();
    const decl = bundle.manifest.roles[role];
    if (!decl) throw new AfError('INVALID_INPUT', `scenario has no role ${role}`);
    return fs.readFileSync(path.join(snapshotDirAbs, decl.prompt), 'utf8');
  }

  knowledgeText(snapshotDirAbs: string): string {
    const bundle = this.get();
    return bundle.manifest.knowledge
      .map((rel) => {
        const abs = path.join(snapshotDirAbs, rel);
        return `\n### ${rel}\n\n${fs.readFileSync(abs, 'utf8')}`;
      })
      .join('\n');
  }

  reportTemplate(snapshotDirAbs: string): string {
    return fs.readFileSync(path.join(snapshotDirAbs, this.get().manifest.reportTemplate), 'utf8');
  }
}

export function loadScenarioBundle(dir: string): ScenarioBundle {
  const manifestPath = path.join(dir, 'scenario.yaml');
  if (!fs.existsSync(manifestPath)) throw new AfError('NOT_FOUND', `scenario.yaml not found in ${dir}`);
  const manifestText = fs.readFileSync(manifestPath, 'utf8');
  let rawManifest: unknown;
  try {
    rawManifest = YAML.parse(manifestText);
  } catch (err) {
    throw new AfError('INVALID_INPUT', `scenario.yaml is not valid YAML: ${(err as Error).message}`);
  }
  const parsed = ScenarioManifestSchema.safeParse(rawManifest);
  if (!parsed.success) {
    throw new AfError(
      'INVALID_INPUT',
      `scenario.yaml failed validation: ${parsed.error.issues.map((i) => `${i.path.join('.')}: ${i.message}`).join('; ')}`,
    );
  }
  const manifest = parsed.data;
  if (!manifest.roles[MAIN_ROLE]) throw new AfError('INVALID_INPUT', 'scenario must declare a main role');

  const files = walkDirectory(dir);
  const digest = computeScenarioDigest(files);

  // Validate referenced resources are inside the bundle.
  const requireFile = (rel: string) => {
    const normalized = path.normalize(rel);
    if (!files.has(normalized)) throw new AfError('INVALID_INPUT', `scenario resource missing: ${rel}`);
  };
  for (const [role, decl] of Object.entries(manifest.roles)) {
    if (!decl.prompt) throw new AfError('INVALID_INPUT', `role ${role} has no prompt`);
    requireFile(decl.prompt);
    for (const skill of decl.skills) {
      const skillRel = path.normalize(skill);
      const prefix = `${skillRel}/`;
      const hasSkill = Array.from(files.keys()).some((key) => key === skillRel || key.startsWith(prefix));
      if (!hasSkill) throw new AfError('INVALID_INPUT', `role ${role} references missing skill ${skill}`);
    }
    for (const tool of decl.tools) {
      if (!tool.startsWith('af.')) {
        throw new AfError('INVALID_INPUT', `role ${role} references unregistered tool ${tool}`);
      }
    }
  }
  for (const knowledge of manifest.knowledge) requireFile(knowledge);
  requireFile(manifest.reportTemplate);

  return {
    id: manifest.id,
    version: manifest.version,
    digest,
    sourceDir: dir,
    manifest,
    files,
    manifestText,
  };
}

function walkDirectory(root: string): Map<string, Buffer> {
  const files = new Map<string, Buffer>();
  let total = 0;
  const visit = (absDir: string, relDir: string) => {
    const entries = fs.readdirSync(absDir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      if (entry.name === 'node_modules' || entry.name === '.git' || entry.name.startsWith('.DS_Store')) continue;
      const abs = path.join(absDir, entry.name);
      const rel = relDir ? path.join(relDir, entry.name) : entry.name;
      const stat = fs.lstatSync(abs);
      if (stat.isSymbolicLink()) throw new AfError('FORBIDDEN', `symbolic links are not allowed in scenario directories: ${rel}`);
      if (stat.isDirectory()) {
        visit(abs, rel);
        continue;
      }
      if (!stat.isFile()) continue;
      if (stat.size > MAX_FILE_BYTES) throw new AfError('INVALID_INPUT', `scenario file too large: ${rel}`);
      total += stat.size;
      if (total > MAX_TOTAL_BYTES) throw new AfError('INVALID_INPUT', 'scenario snapshot exceeds size limit');
      files.set(rel, fs.readFileSync(abs));
    }
  };
  visit(root, '');
  return files;
}

export function computeScenarioDigest(files: Map<string, Buffer>): string {
  const parts: string[] = [];
  for (const rel of Array.from(files.keys()).sort()) {
    parts.push(`${rel}\0${sha256(files.get(rel)!)}`);
  }
  return crypto.createHash('sha256').update(parts.join('\n')).digest('hex');
}

export function scenarioSnapshotInfo(row: {
  id: string;
  scenario_id: string;
  version: string;
  digest: string;
  manifest: string;
  root_rel_dir: string;
}): ScenarioSnapshotInfo {
  return {
    id: row.id,
    scenarioId: row.scenario_id,
    version: row.version,
    digest: row.digest,
    manifest: ScenarioManifestSchema.parse(JSON.parse(row.manifest)),
    snapshotRelDir: row.root_rel_dir,
  };
}
