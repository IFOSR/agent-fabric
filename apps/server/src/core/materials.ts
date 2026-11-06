import { PDFParse } from 'pdf-parse';
import { documentPage, type DocumentPageOptions } from '../web/document-page';
import type { Db } from '../db/db';
import type { BlobStore, TaskFs } from '../storage/store';
import { newId, nowIso, sha256 } from '../util/ids';
import { AfError } from '../util/errors';
import { idempotent } from '../core/idempotency';

export interface MaterialRow {
  id: string;
  artifact_id: string;
  task_id: string;
  version: number;
  kind: string;
  name: string;
  blob_digest: string;
  mime: string;
  size: number;
  meta: string;
  created_at: string;
}

export interface EvidenceRow {
  id: string;
  task_id: string;
  material_version_id: string;
  locator: string;
  quote: string;
  digest: string;
}

const TEXT_MIMES = new Set(['text/plain', 'text/markdown', 'text/csv', 'application/json', 'application/csv']);

export function isTextMaterial(name: string, mime: string): boolean {
  if (TEXT_MIMES.has(mime.split(';')[0].trim())) return true;
  return /\.(md|markdown|txt|csv|json|ya?ml)$/i.test(name);
}

export class MaterialService {
  constructor(
    private readonly db: Db,
    private readonly blobs: BlobStore,
    private readonly taskFs: TaskFs,
    private readonly maxFileBytes = 128 * 1024 * 1024,
  ) {}

  async upload(input: {
    taskId: string;
    userId: string;
    filename: string;
    mime: string;
    buffer: Buffer;
    clientMaterialId?: string | null;
  }): Promise<MaterialRow> {
    if (input.buffer.length === 0) throw new AfError('INVALID_INPUT', 'material file is empty');
    if (input.buffer.length > this.maxFileBytes) throw new AfError('INVALID_INPUT', `material exceeds ${this.maxFileBytes} bytes`);
    const filename = sanitizeFilename(input.filename);
    const blob = this.blobs.putBuffer(input.buffer);

    const existing = input.clientMaterialId
      ? (this.db.read((db) =>
          db
            .prepare(
              `SELECT av.* FROM artifact_versions av WHERE av.task_id = ? AND json_extract(av.meta, '$.clientMaterialId') = ?`,
            )
            .get(input.taskId, input.clientMaterialId),
        ) as MaterialRow | undefined)
      : undefined;
    if (existing) return existing;

    const { result } = await this.db.write(input.taskId, 'material.upload', (tx) => {
      const task = tx.db.prepare('SELECT status FROM tasks WHERE id = ?').get(input.taskId) as { status: string } | undefined;
      if (!task) throw new AfError('NOT_FOUND', 'task not found');
      if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task is stopped');
      return idempotent(tx, `material.upload:${input.taskId}`, input.clientMaterialId, { filename, digest: blob.digest }, () => {
        const artifactId = newId('art');
        tx.db
          .prepare('INSERT INTO artifacts (id, task_id, kind, name, current_version, created_at) VALUES (?, ?, ?, ?, 1, ?)')
          .run(artifactId, input.taskId, 'material', filename, nowIso());
        const versionId = newId('artv');
        const meta = {
          originalName: input.filename,
          uploadedBy: input.userId,
          digest: blob.digest,
          clientMaterialId: input.clientMaterialId ?? null,
        };
        tx.db
          .prepare(
            `INSERT INTO artifact_versions
              (id, artifact_id, task_id, version, kind, name, blob_digest, mime, size, created_by_execution_id, record_id, meta, created_at)
             VALUES (?, ?, ?, 1, 'material', ?, ?, ?, ?, NULL, NULL, ?, ?)`,
          )
          .run(versionId, artifactId, input.taskId, filename, blob.digest, input.mime || guessMime(filename), blob.size, JSON.stringify(meta), nowIso());
        tx.audit({
          type: 'material.uploaded',
          actor: { type: 'user', id: input.userId },
          payload: { artifactVersionId: versionId, artifactId, name: filename, digest: blob.digest, size: blob.size },
        });
        return { id: versionId } as { id: string };
      }).value;
    });

    // Keep a human-readable copy inside the task's persistent materials folder.
    const materialPath = `${result.id}-${filename}`.replace(/[^\w.\-\u4e00-\u9fa5]/g, '_');
    const abs = `${this.taskFs.materialsDir(input.taskId)}/${materialPath}`;
    try {
      const fs = await import('node:fs');
      fs.writeFileSync(abs, input.buffer);
    } catch {
      /* the blob remains authoritative */
    }
    return this.db.read((db) => db.prepare('SELECT * FROM artifact_versions WHERE id = ?').get(result.id)) as MaterialRow;
  }

  list(taskId: string): MaterialRow[] {
    return this.db.read((db) =>
      db
        .prepare("SELECT * FROM artifact_versions WHERE task_id = ? AND kind = 'material' ORDER BY created_at")
        .all(taskId),
    ) as MaterialRow[];
  }

  get(taskId: string, materialVersionId: string): MaterialRow {
    const row = this.db.read((db) => db.prepare('SELECT * FROM artifact_versions WHERE id = ?').get(materialVersionId)) as
      | MaterialRow
      | undefined;
    if (!row) throw new AfError('NOT_FOUND', `material version ${materialVersionId} not found`);
    if (row.task_id !== taskId) throw new AfError('FORBIDDEN', 'material belongs to another task');
    if (!['material', 'web_source'].includes(row.kind)) throw new AfError('INVALID_INPUT', 'artifact is not a material');
    return row;
  }

  async readPage(taskId: string, materialVersionId: string, options: DocumentPageOptions = {}) {
    const material = this.get(taskId, materialVersionId);
    const meta = JSON.parse(material.meta);
    let text: string;
    if (material.kind === 'material' && (/pdf/i.test(material.mime) || /\.pdf$/i.test(material.name))) {
      if (meta.textDigest) text = this.blobs.read(meta.textDigest).toString('utf8');
      else {
        const parser = new PDFParse({ data: new Uint8Array(this.blobs.read(material.blob_digest)) });
        try { text = (await parser.getText()).text; }
        finally { await parser.destroy(); }
        const blob = this.blobs.putText(text);
        await this.db.write(taskId, 'material.text-extracted', (tx) => {
          tx.db.prepare("UPDATE artifact_versions SET meta=json_set(meta, '$.textDigest', ?) WHERE id=?").run(blob.digest, material.id);
        });
      }
    } else {
      if (!isTextMaterial(material.name, material.mime)) throw new AfError('INVALID_INPUT', `unsupported material type: ${material.name}`);
      text = this.blobs.read(material.blob_digest).toString('utf8');
    }
    const page = documentPage(text, options);
    const evidence = page.chunks.map(({ quote, ...position }) => this.ensureEvidence(material, {
      locator: material.kind === 'web_source'
        ? { type: 'web', url: meta.url, title: meta.title, format: meta.sourceFormat, ...position }
        : { type: 'text', ...position }, quote,
    }));
    return { materialVersionId: material.id, name: material.name, digest: material.blob_digest,
      text: page.excerpt, offset: page.offset, nextOffset: page.nextOffset, totalChars: page.totalChars,
      returnedChars: page.returnedChars, truncated: page.truncated,
      evidence: evidence.map((e) => ({ evidenceId: e.id, locator: JSON.parse(e.locator), quote: e.quote })) };
  }

  parseTable(taskId: string, materialVersionId: string): {
    material: MaterialRow;
    header: string[];
    rows: Array<{ rowNumber: number; values: string[]; evidenceId: string }>;
  } {
    const material = this.get(taskId, materialVersionId);
    if (!/\.csv$/i.test(material.name) && material.mime !== 'text/csv') {
      throw new AfError('INVALID_INPUT', 'af.table_parse currently supports CSV materials; convert the sheet to CSV first');
    }
    const text = this.blobs.read(material.blob_digest).toString('utf8');
    const records = parseCsv(text);
    if (records.length === 0) throw new AfError('INVALID_INPUT', 'CSV has no rows');
    const header = records[0];
    const rows = records.slice(1).map((values, idx) => {
      const quote = values.join(' | ');
      const evidence = this.ensureEvidence(material, {
        locator: { type: 'table', sheet: 'csv', rowNumber: idx + 2, columns: header, cells: values },
        quote,
      });
      return { rowNumber: idx + 2, values, evidenceId: evidence.id };
    });
    return { material, header, rows };
  }

  ensureEvidence(
    material: MaterialRow,
    input: { locator: Record<string, unknown>; quote: string },
  ): EvidenceRow {
    const digest = sha256(`${material.blob_digest}:${JSON.stringify(input.locator)}:${input.quote}`);
    const existing = this.db.read((db) =>
      db.prepare('SELECT * FROM evidence WHERE task_id = ? AND digest = ?').get(material.task_id, digest),
    ) as EvidenceRow | undefined;
    if (existing) return existing;
    const id = newId('ev');
    this.db.read((db) =>
      db
        .prepare(
          'INSERT OR IGNORE INTO evidence (id, task_id, material_version_id, locator, quote, digest, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)',
        )
        .run(id, material.task_id, material.id, JSON.stringify(input.locator), input.quote, digest, nowIso()),
    );
    return this.db.read((db) => db.prepare('SELECT * FROM evidence WHERE task_id = ? AND digest = ?').get(material.task_id, digest)) as EvidenceRow;
  }


}

export function parseCsv(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = '';
  let inQuotes = false;
  let i = 0;
  const src = text.replace(/^\uFEFF/, '');
  while (i < src.length) {
    const ch = src[i];
    if (inQuotes) {
      if (ch === '"') {
        if (src[i + 1] === '"') {
          field += '"';
          i += 2;
          continue;
        }
        inQuotes = false;
        i += 1;
        continue;
      }
      field += ch;
      i += 1;
      continue;
    }
    if (ch === '"') {
      inQuotes = true;
      i += 1;
      continue;
    }
    if (ch === ',') {
      row.push(field);
      field = '';
      i += 1;
      continue;
    }
    if (ch === '\r') {
      i += 1;
      continue;
    }
    if (ch === '\n') {
      row.push(field);
      rows.push(row);
      row = [];
      field = '';
      i += 1;
      continue;
    }
    field += ch;
    i += 1;
  }
  if (field.length > 0 || row.length > 0) {
    row.push(field);
    rows.push(row);
  }
  return rows.filter((r) => r.some((cell) => cell.trim() !== ''));
}

function sanitizeFilename(name: string): string {
  const base = name.split(/[\\/]/).pop() ?? 'material';
  const cleaned = base.replace(/[^\w.\-\u4e00-\u9fa5]/g, '_').slice(0, 120);
  return cleaned || 'material';
}

export function guessMime(name: string): string {
  if (/\.csv$/i.test(name)) return 'text/csv';
  if (/\.(md|markdown)$/i.test(name)) return 'text/markdown';
  if (/\.json$/i.test(name)) return 'application/json';
  if (/\.(ya?ml)$/i.test(name)) return 'text/plain';
  return 'text/plain';
}
