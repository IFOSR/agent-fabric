import fs from 'node:fs';
import path from 'node:path';
import YAML from 'yaml';
import { ALL_AF_TOOLS } from '@af/contracts';
import type { AfConfig } from '../config';
import type { Db } from '../db/db';
import type { ScenarioRegistry } from '../scenarios/loader';
import { AfError } from '../util/errors';
import { nowIso } from '../util/ids';
import { resolveInside } from '../storage/store';

export interface ModelProfile {
  provider: string;
  name: string;
  maxTokens: number;
}

export interface ProjectRoleSettings {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  tools: string[];
  skills: string[];
  prompt: string;
  isMain: boolean;
}

export interface ProjectSettings {
  scenarioId: string;
  scenarioVersion: string;
  modelProfile: string;
  disabledRoles: string[];
  profiles: Array<{ id: string; provider: string; name: string; maxTokens: number }>;
  roles: ProjectRoleSettings[];
  availableTools: string[];
}

/**
 * Project-level, non-secret settings that may be changed at runtime:
 * - active model profile and the profile registry
 * - which configured specialist roles are enabled
 * - scenario role prompts/descriptions/tools (the scenario source is updated;
 *   existing tasks keep their immutable snapshots)
 *
 * Provider credentials remain deployment/Pi-host managed and never enter this
 * API or the browser.
 */
export class SettingsService {
  constructor(
    private readonly config: AfConfig,
    private readonly db: Db,
    private readonly scenarios: ScenarioRegistry,
  ) {
    this.applyRoleOverrides();
  }

  private read(key: string): string | null {
    const row = this.db.read((db) => db.prepare('SELECT value FROM app_settings WHERE key=?').get(key)) as
      | { value: string }
      | undefined;
    return row?.value ?? null;
  }

  private write(key: string, value: string): void {
    this.db.read((db) =>
      db
        .prepare(
          `INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, ?)
           ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at`,
        )
        .run(key, value, nowIso()),
    );
  }

  private applyRoleOverrides(): void {
    const raw = this.read('role_tool_overrides');
    if (!raw) return;
    try {
      const parsed = JSON.parse(raw) as Record<string, string[]>;
      for (const [role, tools] of Object.entries(parsed)) {
        if (Array.isArray(tools)) this.config.policies.roleTools[role] = tools;
      }
    } catch {
      /* ignore malformed override */
    }
  }

  private persistRoleOverrides(): void {
    const overrides: Record<string, string[]> = {};
    for (const [role, tools] of Object.entries(this.config.policies.roleTools)) overrides[role] = tools;
    this.write('role_tool_overrides', JSON.stringify(overrides));
  }

  private profiles(): Record<string, ModelProfile> {
    const raw = this.read('model_profiles');
    if (raw) {
      try {
        const parsed = JSON.parse(raw) as Record<string, ModelProfile>;
        if (parsed && Object.keys(parsed).length > 0) return parsed;
      } catch {
        /* fall below */
      }
    }
    return this.config.model.profiles;
  }

  private disabledRolesFor(scenarioId: string): string[] {
    const raw = this.read(`disabled_roles:${scenarioId}`);
    if (!raw) return [];
    try {
      const parsed = JSON.parse(raw);
      return Array.isArray(parsed) ? parsed.filter((r): r is string => typeof r === 'string') : [];
    } catch {
      return [];
    }
  }

  get(): ProjectSettings {
    const bundle = this.scenarios.get();
    const manifest = bundle.manifest;
    const profiles = this.profiles();
    const profileIds = Object.keys(profiles);
    const activeProfile = this.read('model_profile') ?? manifest.modelProfile;
    const validProfile = profileIds.includes(activeProfile) ? activeProfile : profileIds[0] ?? manifest.modelProfile;
    const disabledRoles = this.disabledRolesFor(bundle.id).filter(
      (role) => role !== 'main' && Boolean(manifest.roles[role]),
    );
    const roles = Object.entries(manifest.roles).map(([id, decl]) => {
      let prompt = '';
      try {
        const content = bundle.files.get(decl.prompt);
        prompt = content ? content.toString('utf8') : '';
      } catch {
        prompt = '';
      }
      return {
        id,
        name: decl.name ?? id,
        description: decl.description ?? '',
        enabled: id === 'main' || !disabledRoles.includes(id),
        tools: decl.tools,
        skills: decl.skills,
        prompt,
        isMain: id === 'main',
      };
    });
    return {
      scenarioId: bundle.id,
      scenarioVersion: bundle.version,
      modelProfile: validProfile,
      disabledRoles,
      profiles: profileIds.map((id) => ({ id, ...profiles[id] })),
      roles,
      availableTools: [...ALL_AF_TOOLS],
    };
  }

  update(input: { modelProfile?: string; disabledRoles?: string[] }): ProjectSettings {
    const bundle = this.scenarios.get();
    const profiles = this.profiles();
    if (input.modelProfile !== undefined) {
      if (!profiles[input.modelProfile]) throw new AfError('INVALID_INPUT', `unknown model profile: ${input.modelProfile}`);
      this.write('model_profile', input.modelProfile);
    }
    if (input.disabledRoles !== undefined) {
      const roles = input.disabledRoles.filter((role) => role !== 'main' && Boolean(bundle.manifest.roles[role]));
      this.write(`disabled_roles:${bundle.id}`, JSON.stringify(Array.from(new Set(roles))));
    }
    return this.get();
  }

  addProfile(input: { id: string; provider: string; name: string; maxTokens?: number }): ProjectSettings {
    const id = input.id?.trim();
    if (!id || !/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(id)) throw new AfError('INVALID_INPUT', 'invalid profile id');
    const profiles = { ...this.profiles() };
    profiles[id] = {
      provider: input.provider.trim(),
      name: input.name.trim(),
      maxTokens: input.maxTokens ?? 8192,
    };
    if (!profiles[id].provider || !profiles[id].name) throw new AfError('INVALID_INPUT', 'provider and model are required');
    this.config.model.profiles = profiles;
    this.write('model_profiles', JSON.stringify(profiles));
    if (!this.read('model_profile')) this.write('model_profile', id);
    return this.get();
  }

  deleteProfile(id: string): ProjectSettings {
    const profiles = { ...this.profiles() };
    if (!profiles[id]) throw new AfError('NOT_FOUND', 'model profile not found');
    if (Object.keys(profiles).length <= 1) throw new AfError('INVALID_INPUT', 'at least one model profile is required');
    delete profiles[id];
    this.config.model.profiles = profiles;
    this.write('model_profiles', JSON.stringify(profiles));
    if (this.read('model_profile') === id) this.write('model_profile', Object.keys(profiles)[0]);
    return this.get();
  }

  modelProfileForNewTask(fallback: string): string {
    const active = this.read('model_profile');
    return active && this.profiles()[active] ? active : fallback;
  }

  profile(name: string): ModelProfile | undefined {
    return this.profiles()[name] ?? this.config.model.profiles[name];
  }

  isRoleEnabled(role: string): boolean {
    if (role === 'main') return true;
    return !this.get().disabledRoles.includes(role);
  }

  private scenarioYamlPath(): string {
    return path.join(this.scenarios.sourceDir, 'scenario.yaml');
  }

  private readScenarioYaml(): any {
    const file = this.scenarioYamlPath();
    if (!fs.existsSync(file)) throw new AfError('NOT_FOUND', 'scenario.yaml not found');
    const parsed = YAML.parse(fs.readFileSync(file, 'utf8'));
    if (!parsed?.roles) throw new AfError('INTEGRITY', 'scenario.yaml has no roles');
    return parsed;
  }

  saveAgent(input: {
    id: string;
    name?: string;
    description?: string;
    prompt?: string;
    tools?: string[];
    skills?: string[];
  }): ProjectSettings {
    const id = input.id?.trim();
    if (!id || !/^[a-z0-9][a-z0-9-]*$/.test(id)) throw new AfError('INVALID_INPUT', 'invalid agent id');
    if (input.tools) {
      const unknown = input.tools.filter((tool) => !ALL_AF_TOOLS.includes(tool as any));
      if (unknown.length) throw new AfError('INVALID_INPUT', `unknown tools: ${unknown.join(', ')}`);
    }
    const yaml = this.readScenarioYaml();
    const existing = yaml.roles[id];
    const promptRel = existing?.prompt ?? `prompts/${id}.md`;
    if (!existing && !input.prompt?.trim()) throw new AfError('INVALID_INPUT', 'new agent requires a prompt');
    if (input.prompt !== undefined) {
      if (!input.prompt.trim()) throw new AfError('INVALID_INPUT', 'prompt cannot be empty');
      const promptAbs = path.resolve(this.scenarios.sourceDir, promptRel);
      if (!resolveInside(this.scenarios.sourceDir, promptAbs)) throw new AfError('FORBIDDEN', 'prompt path escapes scenario');
      fs.mkdirSync(path.dirname(promptAbs), { recursive: true });
      fs.writeFileSync(promptAbs, input.prompt);
    }
    const current = existing ?? {};
    yaml.roles[id] = {
      ...current,
      prompt: promptRel,
      ...(input.name !== undefined ? { name: input.name } : {}),
      ...(input.description !== undefined ? { description: input.description } : {}),
      ...(input.tools !== undefined ? { tools: input.tools } : {}),
      ...(input.skills !== undefined ? { skills: input.skills } : {}),
    };
    if (!yaml.roles[id].tools) yaml.roles[id].tools = [];
    fs.writeFileSync(this.scenarioYamlPath(), YAML.stringify(yaml, { lineWidth: 0 }));
    this.config.policies.roleTools[id] = yaml.roles[id].tools;
    this.persistRoleOverrides();
    this.scenarios.reload();
    return this.get();
  }

  deleteAgent(id: string): ProjectSettings {
    if (id === 'main') throw new AfError('INVALID_INPUT', 'main agent cannot be deleted');
    const yaml = this.readScenarioYaml();
    if (!yaml.roles[id]) throw new AfError('NOT_FOUND', 'agent not found');
    const promptRel: string | undefined = yaml.roles[id].prompt;
    delete yaml.roles[id];
    fs.writeFileSync(this.scenarioYamlPath(), YAML.stringify(yaml, { lineWidth: 0 }));
    // Keep the server allowlist entry: existing task snapshots may still
    // contain this role and need to finish/rework with the same tool boundary.
    this.persistRoleOverrides();
    if (promptRel) {
      const promptAbs = path.resolve(this.scenarios.sourceDir, promptRel);
      if (resolveInside(this.scenarios.sourceDir, promptAbs)) fs.rmSync(promptAbs, { force: true });
    }
    const disabled = this.disabledRolesFor(yaml.id).filter((role) => role !== id);
    this.write(`disabled_roles:${yaml.id}`, JSON.stringify(disabled));
    this.scenarios.reload();
    return this.get();
  }
}
