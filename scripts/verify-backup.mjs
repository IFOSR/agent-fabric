#!/usr/bin/env node
/**
 * Restore drill: verify a backup directory in isolation.
 * Checks DB integrity, foreign keys, digest links and report downloadability.
 *
 * Usage: node scripts/verify-backup.mjs --backup=backups/af-...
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
if (!args.backup) {
  console.error('usage: node scripts/verify-backup.mjs --backup=<dir>');
  process.exit(2);
}
const backupDir = path.resolve(ROOT, args.backup);
const dbPath = path.join(backupDir, 'af.sqlite');
if (!fs.existsSync(dbPath)) {
  console.error(`missing ${dbPath}`);
  process.exit(1);
}

function sha256File(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

const db = new Database(dbPath, { readonly: true });
const integrity = db.prepare('PRAGMA integrity_check').pluck().get();
const fkViolations = db.prepare('PRAGMA foreign_key_check').all();
const stats = {
  tasks: db.prepare('SELECT COUNT(*) AS n FROM tasks').pluck().get(),
  auditEvents: db.prepare('SELECT COUNT(*) AS n FROM audit_events').pluck().get(),
  textArtifacts: db.prepare("SELECT COUNT(*) AS n FROM artifact_versions").pluck().get(),
  archives: db.prepare('SELECT COUNT(*) AS n FROM archives').pluck().get(),
  confirmedFindings: db.prepare("SELECT COUNT(*) AS n FROM findings WHERE state='CONFIRMED'").pluck().get(),
};
const versions = db.prepare('SELECT id, kind, name, blob_digest AS digest FROM artifact_versions').all();
const archives = db.prepare('SELECT * FROM archives').all();
const reports = db.prepare("SELECT task_id, id, blob_digest AS digest FROM artifact_versions WHERE kind='report'").all();
db.close();

const blobRoot = path.join(backupDir, 'blobs', 'sha256');
const missing = [];
const mismatched = [];
for (const version of versions) {
  const file = path.join(blobRoot, version.digest.slice(0, 2), version.digest);
  if (!fs.existsSync(file)) {
    missing.push(version.id);
    continue;
  }
  if (sha256File(file) !== version.digest) mismatched.push(version.id);
}
for (const archive of archives) {
  const manifest = path.join(backupDir, 'blobs', 'sha256', archive.manifest_digest.slice(0, 2), archive.manifest_digest);
  if (!fs.existsSync(manifest)) missing.push(`manifest:${archive.id}`);
}
const manifestPath = path.join(backupDir, 'manifest.json');
let backupManifest = null;
if (fs.existsSync(manifestPath)) {
  backupManifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  if (backupManifest.dbSha256 && backupManifest.dbSha256 !== sha256File(dbPath)) {
    mismatched.push('af.sqlite');
  }
}

const ok = integrity === 'ok' && fkViolations.length === 0 && missing.length === 0 && mismatched.length === 0;
console.log(
  JSON.stringify(
    {
      ok,
      backup: path.relative(ROOT, backupDir),
      integrity,
      foreignKeyViolations: fkViolations.length,
      stats,
      reports: reports.length,
      archives: archives.length,
      missingBlobs: missing,
      digestMismatches: mismatched,
      manifest: backupManifest ? { createdAt: backupManifest.createdAt, dbSha256: backupManifest.dbSha256 } : null,
    },
    null,
    2,
  ),
);
process.exit(ok ? 0 : 1);
