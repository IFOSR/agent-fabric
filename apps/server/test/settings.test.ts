import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { startTestServer, type TestServer } from './helpers';

let server: TestServer;
let scenario: string;
beforeEach(async () => {
  scenario = fs.mkdtempSync(path.join(os.tmpdir(), 'af-settings-scenario-'));
  fs.cpSync(path.resolve(__dirname, '../../../scenarios/bank-credit'), scenario, { recursive: true });
  server = await startTestServer({ scenario: { dir: scenario } });
});
afterEach(async () => {
  await server?.close();
  if (scenario) fs.rmSync(scenario, { recursive: true, force: true });
});

describe('settings configuration flows', () => {
  it('uses the first configured model when the manifest default is unavailable', () => {
    server.config.model.profiles = {};
    server.services.settings.addProfile({ id: 'first-model', provider: 'test', name: 'first' });
    expect(server.services.settings.modelProfileForNewTask('missing')).toBe('first-model');
    server.services.settings.addProfile({ id: 'second-model', provider: 'test', name: 'second' });
    expect(server.services.settings.modelProfileForNewTask('missing')).toBe('first-model');
    expect(server.services.settings.profile('toString')).toBeUndefined();
    expect(() => server.services.settings.update({ modelProfile: 'toString' })).toThrow();
  });

  it('keeps Provider registration, model configuration, and the default selection separate', async () => {
    const client = server.client();
    await client.login();
    const original = (await client.request('/api/settings')).data;
    expect(original.availableSkills.some((s: any) => s.id === 'skills/financial-review')).toBe(true);
    const add = await client.request('/api/settings/providers', {
      method: 'POST',
      json: { id: 'test-provider', name: '测试服务' },
    });
    expect(add.status).toBe(200);
    expect(add.data.providers).toContainEqual({ id: 'test-provider', name: '测试服务' });
    expect(
      (await client.request('/api/settings/providers', { method: 'POST', json: { id: 'test-provider' } })).status,
    ).toBe(400);
    const model = await client.request('/api/settings/profiles', {
      method: 'POST',
      json: { id: 'test-model', provider: 'test-provider', name: 'test-model-v1', maxTokens: 1000 },
    });
    expect(model.status).toBe(200);
    expect(model.data.modelProfile).toBe(original.modelProfile);
    expect((await client.request('/api/settings/providers/test-provider', { method: 'DELETE' })).status).toBe(400);
    expect((await client.request('/api/settings/profiles/test-model', { method: 'DELETE' })).status).toBe(200);
    // Retiring a profile must not break launches from existing immutable task snapshots.
    expect(server.services.settings.profile('test-model')?.name).toBe('test-model-v1');
    expect((await client.request('/api/settings/providers/test-provider', { method: 'DELETE' })).status).toBe(200);
    expect(server.services.settings.get().providers.some((p) => p.id === 'test-provider')).toBe(false);
  });

  it('rejects duplicate models and invalid token budgets without changing configuration', async () => {
    const client = server.client();
    await client.login();
    const initial = server.services.settings.get();
    const existing = initial.profiles[0];
    expect(
      (await client.request('/api/settings/profiles', { method: 'POST', json: { ...existing, name: 'overwritten' } }))
        .status,
    ).toBe(400);
    for (const maxTokens of [-1, 0, 0.5]) {
      expect(
        (
          await client.request('/api/settings/profiles', {
            method: 'POST',
            json: { id: 'invalid', provider: 'test', name: 'model', maxTokens },
          })
        ).status,
      ).toBe(400);
    }
    expect(server.services.settings.get().profiles).toEqual(initial.profiles);
    expect((await client.request('/api/settings/profiles/' + initial.modelProfile, { method: 'DELETE' })).status).toBe(
      400,
    );
  });

  it('persists Agent skills, capabilities, enable state and per-Agent models', async () => {
    const client = server.client();
    await client.login();
    await client.request('/api/settings/profiles', {
      method: 'POST',
      json: { id: 'specialist', provider: 'test-provider', name: 'special-model' },
    });
    const body = {
      id: 'new-specialist',
      name: '新研究员',
      description: '财务研究',
      prompt: '分析财务资料。',
      tools: ['af.material_read', 'af.submit_result'],
      skills: ['skills/financial-review'],
      modelProfile: 'specialist',
      enabled: false,
    };
    const created = await client.request('/api/settings/agents', { method: 'POST', json: body });
    expect(created.status).toBe(200);
    expect(created.data.roles.find((r: any) => r.id === body.id)).toMatchObject({ ...body, isMain: false });
    expect(
      (await client.request('/api/settings/agents', { method: 'POST', json: { ...body, name: '重复' } })).status,
    ).toBe(400);
    expect((await client.request('/api/settings/profiles/specialist', { method: 'DELETE' })).status).toBe(400);
    const updated = await client.request('/api/settings/agents/new-specialist', {
      method: 'PUT',
      json: { modelProfile: null, skills: [], enabled: true },
    });
    expect(updated.data.roles.find((r: any) => r.id === body.id)).toMatchObject({
      modelProfile: null,
      skills: [],
      enabled: true,
      tools: body.tools,
    });
    server.services.scenarios.reload();
    expect(server.services.settings.get().roles.find((r) => r.id === body.id)?.enabled).toBe(true);
    expect((await client.request('/api/settings/profiles/specialist', { method: 'DELETE' })).status).toBe(200);
    expect((await client.request('/api/settings/agents/new-specialist', { method: 'DELETE' })).status).toBe(200);
    expect(server.services.settings.get().roles.some((r) => r.id === body.id)).toBe(false);
    expect((await client.request('/api/settings/agents/main', { method: 'DELETE' })).status).toBe(400);
  });

  it('validates references before writing scenario files', async () => {
    const client = server.client();
    await client.login();
    const original = fs.readFileSync(path.join(scenario, 'scenario.yaml'), 'utf8');
    const prompt = fs.readFileSync(path.join(scenario, 'prompts/main.md'), 'utf8');
    for (const patch of [
      { skills: ['../missing'] },
      { modelProfile: 'missing' },
      { tools: ['invalid.tool'] },
      { enabled: false },
    ]) {
      expect(
        (
          await client.request('/api/settings/agents/main', {
            method: 'PUT',
            json: { ...patch, prompt: 'should not be written' },
          })
        ).status,
      ).toBe(400);
    }
    expect(fs.readFileSync(path.join(scenario, 'scenario.yaml'), 'utf8')).toBe(original);
    expect(fs.readFileSync(path.join(scenario, 'prompts/main.md'), 'utf8')).toBe(prompt);
    expect(
      (await client.request('/api/settings/agents/missing', { method: 'PUT', json: { prompt: 'test' } })).status,
    ).toBe(404);
  });

  it('applies an Agent model override to Pi launches from the task snapshot', async () => {
    const client = server.client();
    await client.login();
    await client.request('/api/settings/profiles', {
      method: 'POST',
      json: { id: 'main-override', provider: 'test-provider', name: 'model-for-main' },
    });
    await client.request('/api/settings/agents/main', { method: 'PUT', json: { modelProfile: 'main-override' } });
    const task = await client.createTask();
    const execution = task.executions.find((e: any) => e.role === 'main');
    expect(execution).toBeTruthy();
    // Later changes must not alter the task's captured role configuration.
    await client.request('/api/settings/agents/main', { method: 'PUT', json: { modelProfile: null } });
    server.config.pi.mode = 'real';
    const spec = await server.services.coordinator.buildLaunch(execution.id);
    expect(spec.env.AF_MODEL_PROFILE).toBe('main-override');
    expect(spec.args).toContain('test-provider');
    expect(spec.args).toContain('model-for-main');
    server.config.pi.mode = 'simulated';
  });

  it('allows read-only inspection but rejects all settings mutations without permission', async () => {
    const client = server.client('user_outsider');
    await client.login();
    expect((await client.request('/api/settings')).status).toBe(200);
    for (const [method, endpoint] of [
      ['POST', '/providers'],
      ['DELETE', '/providers/test'],
      ['POST', '/agents'],
      ['PUT', '/agents/main'],
      ['POST', '/profiles'],
    ]) {
      expect((await client.request('/api/settings' + endpoint, { method, json: {} })).status).toBe(403);
    }
  });
});
