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
  modelProfile: string | null;
}

export interface ProjectSettings {
  scenarioId: string;
  scenarioVersion: string;
  modelProfile: string;
  disabledRoles: string[];
  providers: Array<{ id: string; name: string }>;
  availableSkills: Array<{ id: string; name: string; description: string }>;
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
      let migrated = false;
      for (const [role, tools] of Object.entries(parsed)) {
        if (!Array.isArray(tools)) continue;
        // Legacy overrides predate af.recover_execution. Keep upgrading the
        // main role so it can actually perform the recovery decisions the
        // lifecycle sweep routes to it.
        if (
          role === 'main' &&
          tools.includes('af.delegate') &&
          !tools.includes('af.recover_execution') &&
          this.config.policies.roleTools.main?.includes('af.recover_execution')
        ) {
          tools.push('af.recover_execution');
          migrated = true;
        }
        this.config.policies.roleTools[role] = tools;
      }
      if (migrated) this.persistRoleOverrides();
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

  private providers(): Array<{ id: string; name: string }> {
    const saved = JSON.parse(this.read('providers') ?? '[]') as Array<{ id: string; name: string }>;
    const providers = new Map(saved.map((provider) => [provider.id, provider]));
    for (const profile of Object.values(this.profiles())) {
      if (!providers.has(profile.provider)) providers.set(profile.provider, { id: profile.provider, name: profile.provider });
    }
    return [...providers.values()];
  }

  addProvider(input: { id: string; name: string }): ProjectSettings {
    const id = input.id.trim();
    if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(id)) throw new AfError('INVALID_INPUT', 'Provider ID 只能包含字母、数字、点、下划线和连字符');
    const providers = this.providers();
    if (providers.some((p) => p.id === id)) throw new AfError('INVALID_INPUT', '这个 Provider 已存在');
    this.write('providers', JSON.stringify([...providers, { id, name: input.name.trim() || id }]));
    return this.get();
  }

  deleteProvider(id: string): ProjectSettings {
    const providers = this.providers();
    if (!providers.some((p) => p.id === id)) throw new AfError('NOT_FOUND', 'Provider 不存在');
    if (Object.values(this.profiles()).some((p) => p.provider === id)) {
      throw new AfError('INVALID_INPUT', '请先移除这个 Provider 下的模型，再删除 Provider');
    }
    this.write('providers', JSON.stringify(providers.filter((p) => p.id !== id)));
    return this.get();
  }

  private availableSkills(): Array<{ id: string; name: string; description: string }> {
    const bundle = this.scenarios.get();
    const skills = new Map<string, { id: string; name: string; description: string }>();
    for (const [file, content] of bundle.files) {
      if (path.basename(file) !== 'SKILL.md') continue;
      const id = path.dirname(file);
      const source = content.toString('utf8');
      let metadata: { name?: unknown; description?: unknown } = {};
      try { if (source.startsWith('---')) metadata = YAML.parse(source.split('---')[1]) ?? {}; } catch { /* display the path */ }
      skills.set(id, { id, name: typeof metadata.name === 'string' ? metadata.name : path.basename(id), description: typeof metadata.description === 'string' ? metadata.description : '' });
    }
    for (const role of Object.values(bundle.manifest.roles)) {
      for (const id of role.skills) if (!skills.has(id)) skills.set(id, { id, name: path.basename(id), description: '' });
    }
    return [...skills.values()];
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
        modelProfile: decl.modelProfile ?? null,
      };
    });
    return {
      scenarioId: bundle.id,
      scenarioVersion: bundle.version,
      modelProfile: validProfile,
      disabledRoles,
      providers: this.providers(),
      availableSkills: this.availableSkills(),
      profiles: profileIds.map((id) => ({ id, ...profiles[id] })),
      roles,
      availableTools: [...ALL_AF_TOOLS],
    };
  }

  update(input: { modelProfile?: string; disabledRoles?: string[] }): ProjectSettings {
    const bundle = this.scenarios.get();
    const profiles = this.profiles();
    if (input.modelProfile !== undefined) {
      if (!Object.hasOwn(profiles, input.modelProfile)) throw new AfError('INVALID_INPUT', `unknown model profile: ${input.modelProfile}`);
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
    if (Object.hasOwn(profiles, id)) throw new AfError('INVALID_INPUT', '模型配置 ID 已存在，请使用不同的 ID');
    if (input.maxTokens !== undefined && (!Number.isSafeInteger(input.maxTokens) || input.maxTokens < 1)) {
      throw new AfError('INVALID_INPUT', 'Token 上限必须是正整数');
    }
    profiles[id] = {
      provider: input.provider.trim(),
      name: input.name.trim(),
      maxTokens: input.maxTokens ?? 8192,
    };
    if (!profiles[id].provider || !profiles[id].name) throw new AfError('INVALID_INPUT', 'provider and model are required');
    this.config.model.profiles = profiles;
    this.write('model_profiles', JSON.stringify(profiles));
    return this.get();
  }

  deleteProfile(id: string): ProjectSettings {
    const profiles = { ...this.profiles() };
    if (!Object.hasOwn(profiles, id)) throw new AfError('NOT_FOUND', 'model profile not found');
    if (Object.keys(profiles).length <= 1) throw new AfError('INVALID_INPUT', 'at least one model profile is required');
    const users = this.get().roles.filter((role) => role.modelProfile === id);
    if (users.length) throw new AfError('INVALID_INPUT', `请先更换这些 Agent 的模型：${users.map((role) => role.name).join('、')}`);
    if (this.get().modelProfile === id) throw new AfError('INVALID_INPUT', '请先选择另一个默认模型');
    this.write('providers', JSON.stringify(this.providers()));
    const retired = JSON.parse(this.read('retired_model_profiles') ?? '{}');
    retired[id] = profiles[id];
    this.write('retired_model_profiles', JSON.stringify(retired));
    delete profiles[id];
    this.config.model.profiles = profiles;
    this.write('model_profiles', JSON.stringify(profiles));
    return this.get();
  }

  modelProfileForNewTask(fallback: string): string {
    const active = this.get().modelProfile;
    return Object.hasOwn(this.profiles(), active) ? active : fallback;
  }

  profile(name: string): ModelProfile | undefined {
    const current = this.profiles();
    const retired = JSON.parse(this.read('retired_model_profiles') ?? '{}') as Record<string, ModelProfile>;
    return Object.hasOwn(current, name) ? current[name] : Object.hasOwn(retired, name) ? retired[name] : undefined;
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
    modelProfile?: string | null;
    enabled?: boolean;
  }, create = false): ProjectSettings {
    const id = input.id?.trim();
    if (!id || !/^[a-z0-9][a-z0-9-]*$/.test(id)) throw new AfError('INVALID_INPUT', 'invalid agent id');
    if (input.tools) {
      const unknown = input.tools.filter((tool) => !ALL_AF_TOOLS.includes(tool as any));
      if (unknown.length) throw new AfError('INVALID_INPUT', `unknown tools: ${unknown.join(', ')}`);
    }
    if (input.modelProfile && !Object.hasOwn(this.profiles(), input.modelProfile)) throw new AfError('INVALID_INPUT', '所选模型不存在');
    if (input.skills) {
      const available = new Set(this.availableSkills().map((skill) => skill.id));
      if (input.skills.some((skill) => !available.has(skill))) throw new AfError('INVALID_INPUT', '所选 Skill 不在当前场景中');
    }
    if (id === 'main' && input.enabled === false) throw new AfError('INVALID_INPUT', '主 Agent 必须保持启用');
    const yaml = this.readScenarioYaml();
    const existing = Object.hasOwn(yaml.roles, id) ? yaml.roles[id] : undefined;
    if (create && existing) throw new AfError('INVALID_INPUT', 'Agent ID 已存在');
    if (!create && !existing) throw new AfError('NOT_FOUND', 'Agent 不存在');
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
      ...(input.modelProfile !== undefined ? { modelProfile: input.modelProfile || undefined } : {}),
    };
    if (!yaml.roles[id].tools) yaml.roles[id].tools = [];
    fs.writeFileSync(this.scenarioYamlPath(), YAML.stringify(yaml, { lineWidth: 0 }));
    this.config.policies.roleTools[id] = yaml.roles[id].tools;
    this.persistRoleOverrides();
    this.scenarios.reload();
    if (input.enabled !== undefined) {
      const disabled = this.disabledRolesFor(yaml.id).filter((role) => role !== id);
      if (!input.enabled) disabled.push(id);
      this.write(`disabled_roles:${yaml.id}`, JSON.stringify(disabled));
    }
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
