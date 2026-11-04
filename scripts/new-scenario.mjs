#!/usr/bin/env node
/**
 * Scaffold a new vertical scenario from the tender-bid example.
 *
 *   pnpm scenario:new -- --id=bank-guarantee --name="银行保函审查"
 *
 * It copies the example, rewrites the scenario id, and prints the roleTools
 * snippet that still has to be registered in deploy/af.config.yaml. It does NOT
 * silently change the active scenario or permissions.
 */
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const requireFromServer = createRequire(path.join(ROOT, 'apps/server/package.json'));
const YAML = requireFromServer('yaml');

const args = Object.fromEntries(
  process.argv.slice(2).map((arg) => {
    const [k, ...v] = arg.replace(/^--/, '').split('=');
    return [k, v.join('=') || 'true'];
  }),
);
const id = args.id;
if (!id || !/^[a-z0-9][a-z0-9-]*$/.test(id)) {
  console.error('usage: pnpm scenario:new -- --id=<lowercase-id> [--name="中文名称"] [--from=scenarios/tender-bid] [--force]');
  process.exit(2);
}
const from = path.resolve(ROOT, args.from ?? 'scenarios/tender-bid');
const out = path.resolve(ROOT, args.out ?? `scenarios/${id}`);
if (!fs.existsSync(from)) {
  console.error(`source scenario not found: ${from}`);
  process.exit(1);
}
if (fs.existsSync(out) && args.force !== 'true') {
  console.error(`target already exists: ${out} (use --force to overwrite)`);
  process.exit(1);
}
fs.rmSync(out, { recursive: true, force: true });
fs.cpSync(from, out, { recursive: true });
const scenarioPath = path.join(out, 'scenario.yaml');
let yamlText = fs.readFileSync(scenarioPath, 'utf8');
yamlText = yamlText.replace(/^id:\s*.*$/m, `id: ${id}`);
fs.writeFileSync(scenarioPath, yamlText);

const manifest = YAML.parse(yamlText);
const roleTools = Object.fromEntries(
  Object.entries(manifest.roles).map(([role, decl]) => [role, decl.tools ?? []]),
);

console.log(`\n✔ scaffolded ${path.relative(ROOT, out)}\n`);
console.log('1) 修改 prompts/、knowledge/、templates/、samples/ 和 scenario.yaml。');
console.log('2) 在 deploy/af.config.yaml 的 policies.roleTools 增加这些角色：\n');
console.log(
  Object.entries(roleTools)
    .filter(([role]) => role !== 'main')
    .map(([role, tools]) => `    ${role}:\n${tools.map((t) => `      - ${t}`).join('\n')}`)
    .join('\n'),
);
console.log('\n3) 校验：');
console.log(`   pnpm scenario:validate -- --scenario=${path.relative(ROOT, out)}`);
console.log('\n4) 修改 deploy/af.config.yaml 的 scenario.dir 为新目录，重启 AF；');
console.log('   已有任务继续使用旧快照，不会被改写。');
