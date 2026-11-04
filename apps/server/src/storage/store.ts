import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { newId, sha256 } from '../util/ids';
import { AfError } from '../util/errors';

export interface BlobRef {
  digest: string;
  size: number;
  relPath: string;
}

/**
 * Content-addressed, immutable blob store. Writes go to a temp file, are
 * fsynced, hashed and renamed atomically; the same digest always maps to the
 * same bytes, so an existing blob is never overwritten.
 */
export class BlobStore {
  private readonly blobsDir: string;
  private readonly tmpDir: string;

  constructor(dataDir: string) {
    this.blobsDir = path.join(dataDir, 'blobs', 'sha256');
    this.tmpDir = path.join(dataDir, 'blobs', '.tmp');
    fs.mkdirSync(this.blobsDir, { recursive: true });
    fs.mkdirSync(this.tmpDir, { recursive: true });
  }

  pathFor(digest: string): string {
    if (!/^[0-9a-f]{64}$/.test(digest)) throw new AfError('INVALID_INPUT', `invalid digest ${digest}`);
    return path.join(this.blobsDir, digest.slice(0, 2), digest);
  }

  has(digest: string): boolean {
    return fs.existsSync(this.pathFor(digest));
  }

  putBuffer(buffer: Buffer): BlobRef {
    const digest = sha256(buffer);
    const target = this.pathFor(digest);
    if (fs.existsSync(target)) return { digest, size: buffer.length, relPath: this.relPath(digest) };
    fs.mkdirSync(path.dirname(target), { recursive: true });
    const tmp = path.join(this.tmpDir, `${digest}.${newId('tmp')}`);
    const fd = fs.openSync(tmp, 'w');
    try {
      fs.writeSync(fd, buffer);
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    try {
      fs.renameSync(tmp, target);
    } catch (err: any) {
      if (err?.code !== 'EEXIST' && fs.existsSync(target) === false) throw err;
      fs.rmSync(tmp, { force: true });
    }
    return { digest, size: buffer.length, relPath: this.relPath(digest) };
  }

  putFile(sourcePath: string): BlobRef {
    const buf = fs.readFileSync(sourcePath);
    return this.putBuffer(buf);
  }

  /** Write a UTF-8 text blob. */
  putText(text: string): BlobRef {
    return this.putBuffer(Buffer.from(text, 'utf8'));
  }

  read(digest: string): Buffer {
    const p = this.pathFor(digest);
    if (!fs.existsSync(p)) throw new AfError('INTEGRITY', `blob ${digest} is missing`);
    const buf = fs.readFileSync(p);
    if (sha256(buf) !== digest) throw new AfError('INTEGRITY', `blob ${digest} failed digest verification`);
    return buf;
  }

  readText(digest: string): string {
    return this.read(digest).toString('utf8');
  }

  private relPath(digest: string): string {
    return `blobs/sha256/${digest.slice(0, 2)}/${digest}`;
  }
}

export class TaskFs {
  constructor(readonly dataDir: string) {}

  taskDir(taskId: string): string {
    return path.join(this.dataDir, 'tasks', taskId);
  }

  snapshotDir(taskId: string, snapshotId: string): string {
    return path.join(this.taskDir(taskId), 'snapshots', snapshotId);
  }

  materialsDir(taskId: string): string {
    return path.join(this.taskDir(taskId), 'materials');
  }

  runDir(taskId: string, executionId: string): string {
    return path.join(this.dataDir, 'runs', executionId);
  }

  runInputDir(taskId: string, executionId: string): string {
    return path.join(this.runDir(taskId, executionId), 'input');
  }

  runWorkDir(taskId: string, executionId: string): string {
    return path.join(this.runDir(taskId, executionId), 'work');
  }

  runOutputDir(taskId: string, executionId: string): string {
    return path.join(this.runDir(taskId, executionId), 'output');
  }

  sessionDir(taskId: string, sessionId: string): string {
    return path.join(this.dataDir, 'sessions', sessionId);
  }

  archiveDir(taskId: string): string {
    return path.join(this.taskDir(taskId), 'archive');
  }

  exportsDir(taskId: string): string {
    return path.join(this.taskDir(taskId), 'exports');
  }

  prepareTaskDirs(taskId: string): void {
    for (const dir of [
      this.taskDir(taskId),
      this.materialsDir(taskId),
      this.archiveDir(taskId),
      this.exportsDir(taskId),
      path.join(this.taskDir(taskId), 'snapshots'),
    ]) {
      fs.mkdirSync(dir, { recursive: true });
    }
  }

  prepareRunDirs(taskId: string, executionId: string): void {
    for (const dir of [
      this.runInputDir(taskId, executionId),
      this.runWorkDir(taskId, executionId),
      this.runOutputDir(taskId, executionId),
    ]) {
      fs.mkdirSync(dir, { recursive: true });
    }
  }

  prepareSessionDir(taskId: string, sessionId: string): void {
    fs.mkdirSync(this.sessionDir(taskId, sessionId), { recursive: true });
  }

  /**
   * Import a file produced inside an execution's output directory.
   * Rejects symlinks, directories, path escapes and oversized files.
   */
  readOutputFile(taskId: string, executionId: string, relPath: string, maxBytes = 32 * 1024 * 1024): Buffer {
    const root = this.runOutputDir(taskId, executionId);
    const resolved = path.resolve(root, relPath);
    if (!resolveInside(root, resolved)) throw new AfError('FORBIDDEN', `output path escapes execution workspace: ${relPath}`);
    const stat = lstatInside(resolved);
    if (stat.size > maxBytes) throw new AfError('INVALID_INPUT', `file too large: ${stat.size} bytes`);
    return fs.readFileSync(resolved);
  }

  writeOutputFile(taskId: string, executionId: string, relPath: string, content: string | Buffer): string {
    const root = this.runOutputDir(taskId, executionId);
    const resolved = path.resolve(root, relPath);
    if (!resolveInside(root, resolved)) throw new AfError('FORBIDDEN', `output path escapes execution workspace: ${relPath}`);
    fs.mkdirSync(path.dirname(resolved), { recursive: true });
    fs.writeFileSync(resolved, content);
    return resolved;
  }
}

export function resolveInside(root: string, candidate: string): boolean {
  const rootResolved = path.resolve(root);
  const rel = path.relative(rootResolved, path.resolve(candidate));
  return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel);
}

export function lstatInside(absPath: string): fs.Stats {
  const stat = fs.lstatSync(absPath);
  if (stat.isSymbolicLink()) throw new AfError('FORBIDDEN', 'symbolic links are not allowed in task workspaces');
  if (!stat.isFile()) throw new AfError('INVALID_INPUT', 'expected a regular file');
  return stat;
}

export function safeRelPath(input: string): string {
  if (!input || path.isAbsolute(input)) throw new AfError('INVALID_INPUT', `invalid relative path: ${input}`);
  const normalized = path.normalize(input);
  if (normalized.startsWith('..')) throw new AfError('FORBIDDEN', `path escapes workspace: ${input}`);
  return normalized;
}

export function fileDigest(absPath: string): string {
  return crypto.createHash('sha256').update(fs.readFileSync(absPath)).digest('hex');
}
