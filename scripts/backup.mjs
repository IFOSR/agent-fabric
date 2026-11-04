#!/usr/bin/env node
/**
 * Consistent AF backup:
 *  - SQLite Online Backup API snapshot (never copy the live main file)
 *  - immutable blobs
 *  - task snapshots / archive / exports
 *  - Pi session files
 *
 * Usage: node scripts/backup.mjs [--data-dir=var] [--out=backups/af-<ts>]
 */
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const require = createRequire(path.join(ROOT, 'apps/server/package.json'));
const Database = require('better-sqlite3');

const args = Object.fromEntries(
  process.argv.slice(2).map((arg) => {
    const [k, ...v] = arg.replace(/^--/, '').split('=');
    return [k, v.join('=') || 'true'];
  }),
);
const dataDir = path.resolve(ROOT, args['data-dir'] ?? 'var');
const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const outDir = path.resolve(ROOT, args.out ?? path.join('backups', `af-${stamp}`));

function digestFile(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function copyTree(src, dst) {
  if (!fs.existsSync(src)) return 0;
  let count = 0;
  const walk = (from, to) => {
    fs.mkdirSync(to, { recursive: true });
    for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
      const absFrom = path.join(from, entry.name);
      const absTo = path.join(to, entry.name);
      if (entry.isSymbolicLink()) continue;
      if (entry.isDirectory()) {
        walk(absFrom, absTo);
      } else if (entry.isFile()) {
        fs.copyFileSync(absFrom, absTo);
        count += 1;
      }
    }
  };
  walk(src, dst);
  return count;
}

async function main() {
  const liveDb = path.join(dataDir, 'db', 'af.sqlite');
  if (!fs.existsSync(liveDb)) throw new Error(`database not found: ${liveDb}`);
  fs.mkdirSync(outDir, { recursive: true });

  const db = new Database(liveDb, { readonly: true });
  await db.backup(path.join(outDir, 'af.sqlite'));
  db.close();

  const copied = {
    blobs: copyTree(path.join(dataDir, 'blobs', 'sha256'), path.join(outDir, 'blobs', 'sha256')),
    tasks: copyTree(path.join(dataDir, 'tasks'), path.join(outDir, 'tasks')),
    sessions: copyTree(path.join(dataDir, 'sessions'), path.join(outDir, 'sessions')),
    runs: copyTree(path.join(dataDir, 'runs'), path.join(outDir, 'runs')),
  };

  const backupDb = new Database(path.join(outDir, 'af.sqlite'), { readonly: true });
  const integrity = backupDb.prepare('PRAGMA integrity_check').pluck().get();
  const foreignKeys = backupDb.prepare('PRAGMA foreign_key_check').all();
  const stats = {
    tasks: backupDb.prepare('SELECT COUNT(*) AS n FROM tasks').pluck().get(),
    executions: backupDb.prepare('SELECT COUNT(*) AS n FROM executions').pluck().get(),
    auditEvents: backupDb.prepare('SELECT COUNT(*) AS n FROM audit_events').pluck().get(),
    artifacts: backupDb.prepare('SELECT COUNT(*) AS n FROM artifact_versions').pluck().get(),
    archives: backupDb.prepare('SELECT COUNT(*) AS n FROM archives').pluck().get(),
  };
  const blobs = backupDb
    .prepare('SELECT blob_digest AS digest FROM artifact_versions')
    .all()
    .map((row) => row.digest);
  backupDb.close();

  const missingBlobs = blobs.filter((digest) => !fs.existsSync(path.join(outDir, 'blobs', 'sha256', digest.slice(0, 2), digest)));
  if (integrity !== 'ok') throw new Error(`backup integrity_check failed: ${integrity}`);
  if (foreignKeys.length > 0) throw new Error(`backup foreign_key_check failed: ${foreignKeys.length} rows`);
  if (missingBlobs.length > 0) throw new Error(`backup is missing ${missingBlobs.length} referenced blobs`);

  const manifest = {
    createdAt: new Date().toISOString(),
    sourceDataDir: dataDir,
    dbSha256: digestFile(path.join(outDir, 'af.sqlite')),
    stats,
    copiedFiles: copied,
    blobCount: blobs.length,
    integrity,
  };
  fs.writeFileSync(path.join(outDir, 'manifest.json'), JSON.stringify(manifest, null, 2));
  console.log(JSON.stringify({ ok: true, backup: path.relative(ROOT, outDir), ...manifest }, null, 2));
}

main().catch((err) => {
  console.error(`backup failed: ${err.message}`);
  process.exit(1);
});
