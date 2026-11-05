import type { AfConfig } from '../config';
import type { Db } from '../db/db';
import type { ScenarioRegistry } from '../scenarios/loader';
import { AfError } from '../util/errors';
import { nowIso } from '../util/ids';

export interface ProjectSettings {
  scenarioId: string;
  scenarioVersion: string;
  modelProfile: string;
  disabledRoles: string[];
  profiles: Array<{ id: string; provider: string; name: string; maxTokens: number }>;
  roles: Array<{ id: string; enabled: boolean; tools: string[] }>;
}

/**
 * Project-level, non-secret settings that a user may change at runtime.
 * Provider credentials stay in the deployment/Pi host; this only selects a
 * declared profile and which configured roles are available for delegation.
 */
export class SettingsService {
  constructor(
    private readonly config: AfConfig,
    private readonly db: Db,
    private readonly scenarios: ScenarioRegistry,
  ) {}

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

  get(): ProjectSettings {
    const bundle = this.scenarios.get();
    const manifest = bundle.manifest;
    const profileIds = Object.keys(this.config.model.profiles);
    const activeProfile = this.read('model_profile') ?? manifest.modelProfile;
    if (!profileIds.includes(activeProfile)) {
      // A removed deployment profile should not break the settings endpoint.
      this.write('model_profile', manifest.modelProfile);
    }
    let disabledRoles: string[] = [];
    const raw = this.read(`disabled_roles:${bundle.id}`);
    if (raw) {
      try {
        const parsed = JSON.parse(raw);
        if (Array.isArray(parsed)) disabledRoles = parsed.filter((r): r is string => typeof r === 'string');
      } catch {
        disabledRoles = [];
      }
    }
    disabledRoles = disabledRoles.filter((role) => role !== 'main' && Boolean(manifest.roles[role]));
    return {
      scenarioId: bundle.id,
      scenarioVersion: bundle.version,
      modelProfile: profileIds.includes(activeProfile) ? activeProfile : manifest.modelProfile,
      disabledRoles,
      profiles: profileIds.map((id) => {
        const p = this.config.model.profiles[id];
        return { id, provider: p.provider, name: p.name, maxTokens: p.maxTokens };
      }),
      roles: Object.keys(manifest.roles)
        .filter((role) => role !== 'main')
        .map((role) => ({
          id: role,
          enabled: !disabledRoles.includes(role),
          tools: manifest.roles[role].tools,
        })),
    };
  }

  update(input: { modelProfile?: string; disabledRoles?: string[] }): ProjectSettings {
    const bundle = this.scenarios.get();
    if (input.modelProfile !== undefined) {
      if (!this.config.model.profiles[input.modelProfile]) {
        throw new AfError('INVALID_INPUT', `unknown model profile: ${input.modelProfile}`);
      }
      this.write('model_profile', input.modelProfile);
    }
    if (input.disabledRoles !== undefined) {
      const roles = input.disabledRoles.filter((role) => role !== 'main' && Boolean(bundle.manifest.roles[role]));
      this.write(`disabled_roles:${bundle.id}`, JSON.stringify(Array.from(new Set(roles))));
    }
    return this.get();
  }

  modelProfileForNewTask(fallback: string): string {
    const active = this.read('model_profile');
    return active && this.config.model.profiles[active] ? active : fallback;
  }

  isRoleEnabled(role: string): boolean {
    if (role === 'main') return true;
    return !this.get().disabledRoles.includes(role);
  }
}
