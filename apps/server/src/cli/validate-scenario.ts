#!/usr/bin/env node
/**
 * Validate a scenario package before switching the active scenario.
 *
 *   pnpm scenario:validate -- --scenario=scenarios/tender-bid
 *
 * Checks: manifest/schema, referenced files, report template, role tool
 * declarations, and the effective intersection with server policies.roleTools.
 */
import path from 'node:path';
import fs from 'node:fs';
import { loadConfig, findRepoRoot } from '../config';
import { loadScenarioBundle } from '../scenarios/loader';
import { PolicyEngine } from '../governance/policy';
import { parseReportTemplate } from '../core/report';
import { ALL_AF_TOOLS } from '@af/contracts';

const args = Object.fromEntries(
  process.argv.slice(2).map((arg) => {
    const [k, ...v] = arg.replace(/^--/, '').split('=');
    return [k, v.join('=') || 'true'];
  }),
);
const repoRoot = findRepoRoot(__dirname);
const config = loadConfig({ repoRoot, configPath: args.config ? path.resolve(repoRoot, args.config) : undefined });
const scenarioDir = path.resolve(repoRoot, args.scenario ?? config.scenario.dir);
const errors: string[] = [];
const warnings: string[] = [];

let bundle;
try {
  bundle = loadScenarioBundle(scenarioDir);
} catch (err) {
  console.error(`✖ scenario load failed: ${(err as Error).message}`);
  process.exit(1);
}
const policy = new PolicyEngine(config, {} as any);
const manifest = bundle.manifest;
const tools = new Set<string>(ALL_AF_TOOLS);
const roleReports: any[] = [];

for (const [role, decl] of Object.entries(manifest.roles)) {
  const unknown = decl.tools.filter((t) => !tools.has(t));
  const serverTools = policy.serverToolsForRole(role);
  const effective = policy.effectiveTools(role, manifest, null);
  const missing = decl.tools.filter((t) => !serverTools.includes(t));
  if (unknown.length) errors.push(`role ${role}: unknown AF tools ${unknown.join(', ')}`);
  if (role !== 'main' && decl.tools.length === 0) errors.push(`role ${role}: declares no tools`);
  if (role !== 'main' && effective.length === 0) {
    errors.push(`role ${role}: effective tool set is empty (check policies.roleTools in deploy/af.config.yaml)`);
  }
  if (missing.length) errors.push(`role ${role}: not registered in policies.roleTools: ${missing.join(', ')}`);
  roleReports.push({ role, prompt: decl.prompt, declaredTools: decl.tools.length, effectiveTools: effective.length, skills: decl.skills });
}

let templateSections: string[] = [];
try {
  const templatePath = path.join(scenarioDir, manifest.reportTemplate);
  templateSections = parseReportTemplate(fs.readFileSync(templatePath, 'utf8')).map((s) => `${s.key}:${s.title}`);
} catch (err) {
  errors.push(`report template: ${(err as Error).message}`);
}

for (const checkpoint of manifest.checkpoints) {
  if (!checkpoint.factKey) errors.push(`checkpoint ${checkpoint.id}: factKey is required`);
}

if (!manifest.roles.main) errors.push('scenario must declare a main role');
if (manifest.roles.main && policy.effectiveTools('main', manifest, null).length === 0) {
  errors.push('main role has no effective tools');
}
if (manifest.knowledge.length === 0) warnings.push('scenario has no knowledge files');
if (manifest.checkpoints.length === 0) warnings.push('scenario has no human checkpoints');

const report = {
  ok: errors.length === 0,
  scenario: {
    id: bundle.id,
    version: bundle.version,
    digest: bundle.digest,
    dir: path.relative(repoRoot, scenarioDir),
    roles: Object.keys(manifest.roles),
    checkpoints: manifest.checkpoints.map((c) => c.id),
    reportTemplate: templateSections,
    knowledge: manifest.knowledge,
  },
  roles: roleReports,
  errors,
  warnings,
};
console.log(JSON.stringify(report, null, 2));
process.exit(errors.length === 0 ? 0 : 1);
