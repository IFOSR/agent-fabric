#!/usr/bin/env node
/**
 * better-sqlite3 is a native module. Some package managers or CI images block
 * dependency build scripts by default; this check makes a fresh checkout work
 * even when that happens. It is a no-op when the binding already loads.
 */
import path from 'node:path';
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const requireFromServer = createRequire(path.join(ROOT, 'apps/server/package.json'));

function works() {
  try {
    const Database = requireFromServer('better-sqlite3');
    const db = new Database(':memory:');
    db.exec('CREATE TABLE t (a INTEGER)');
    db.prepare('INSERT INTO t VALUES (?)').run(1);
    db.prepare('SELECT * FROM t').all();
    db.close();
    return true;
  } catch {
    return false;
  }
}

if (works()) process.exit(0);

try {
  const pkgPath = requireFromServer.resolve('better-sqlite3/package.json');
  const pkgDir = path.dirname(pkgPath);
  console.error('[af] better-sqlite3 binding missing; rebuilding from source…');
  execFileSync('npm', ['rebuild', '--build-from-source', '--no-audit', '--no-fund'], {
    cwd: pkgDir,
    stdio: 'inherit',
    env: { ...process.env, npm_config_build_from_source: 'true' },
  });
} catch (err) {
  console.error(`[af] failed to rebuild better-sqlite3: ${err.message}`);
  process.exit(1);
}

if (!works()) {
  console.error('[af] better-sqlite3 still does not load after rebuild');
  process.exit(1);
}
