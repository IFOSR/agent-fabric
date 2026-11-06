import type { AfConfig } from '../config';
import type { Db } from '../db/db';
import type { BlobStore } from '../storage/store';
import type { MaterialService } from '../core/materials';
import type { ExecutionRow } from '../core/auth';
import { newId, nowIso } from '../util/ids';
import { AfError } from '../util/errors';
import { safeFetch } from './ssrf';
import { extractDocument } from './extract';
import { documentPage } from './document-page';
import type { MaterialRow } from '../core/materials';
import { PDFParse } from 'pdf-parse';
import { searchWeb, type SearchResult } from './search';

export interface WebSearchInput {
  query: string;
  limit?: number;
  page?: number;
}

export interface WebFetchInput {
  url: string;
  focus?: string[];
  maxChars?: number;
  offset?: number;
  refresh?: boolean;
}

export interface WebSourceResult {
  sourceArtifactVersionId: string;
  offset: number;
  nextOffset: number | null;
  cached: boolean;
  url: string;
  finalUrl: string;
  title: string;
  fetchedAt: string;
  contentType: string;
  charset: string;
  publishedAt: string | null;
  totalChars: number;
  returnedChars: number;
  truncated: boolean;
  excerpt: string;
  evidence: Array<{
    evidenceId: string;
    locator: { type: 'web'; url: string; title: string; startLine: number; endLine: number };
    quote: string;
  }>;
}

export class WebService {
  constructor(
    private readonly config: AfConfig,
    private readonly db: Db,
    private readonly blobs: BlobStore,
    private readonly materials: MaterialService,
  ) {}

  async search(execution: ExecutionRow, input: WebSearchInput): Promise<{ query: string; results: SearchResult[]; searchedAt: string; page: number; nextPage: number | null }> {
    const query = input.query?.trim();
    if (!query) throw new AfError('INVALID_INPUT', 'search query is required');
    const limit = Math.max(1, Math.min(input.limit ?? this.config.web.maxResults, 50));
    const page = Math.max(1, Math.floor(input.page ?? 1));
    const results = await searchWeb(query, {
      limit, page,
      timeoutMs: this.config.web.searchTimeoutMs,
      maxBytes: this.config.web.maxBytes,
    });
    const searchedAt = nowIso();
    await this.db.write(execution.task_id, 'web.search', (tx) => {
      tx.audit({
        type: 'web.search',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: execution.role },
        payload: {
          query, page, limit,
          resultCount: results.length,
          results: results.map((r) => ({ title: r.title, url: r.url })),
        },
      });
    });
    return { query, results, searchedAt, page, nextPage: results.length > 0 ? page + 1 : null };
  }

  async fetch(execution: ExecutionRow, input: WebFetchInput): Promise<WebSourceResult> {
    const rawUrl = input.url?.trim();
    if (!rawUrl) throw new AfError('INVALID_INPUT', 'url is required');
    const cached = !input.refresh && this.config.web.cacheTtlSeconds > 0 ? this.db.read((db) => db.prepare(
      `SELECT * FROM artifact_versions WHERE task_id=? AND kind='web_source'
       AND (json_extract(meta,'$.requestedUrl')=? OR json_extract(meta,'$.url')=?)
       AND json_extract(meta,'$.fetchedAt') >= ? ORDER BY created_at DESC LIMIT 1`,
    ).get(execution.task_id, rawUrl, rawUrl, new Date(Date.now() - this.config.web.cacheTtlSeconds * 1000).toISOString())) as MaterialRow | undefined : undefined;
    if (cached) return this.readSource(cached, input, true);
    const res = await safeFetch(rawUrl, {
      timeoutMs: this.config.web.fetchTimeoutMs,
      maxPdfBytes: this.config.web.maxPdfBytes,
      maxBytes: this.config.web.maxBytes,
    });
    if (res.status >= 400) throw new AfError('INVALID_INPUT', `source returned HTTP ${res.status}`);

    const contentType = res.contentType || 'application/octet-stream';
    const isPdf = /pdf/i.test(contentType) || /\.pdf$/i.test(new URL(res.finalUrl).pathname);
    let doc: {
      title: string;
      text: string;
      contentType: string;
      charset: string;
      publishedAt: string | null;
    };
    if (isPdf) {
      let parser: PDFParse | null = null;
      try {
        parser = new PDFParse({ data: new Uint8Array(res.bytes) });
        const parsed = await parser.getText();
        doc = {
          title: decodeURIComponent(new URL(res.finalUrl).pathname.split('/').pop() || 'PDF document'),
          text: parsed.text,
          contentType: 'application/pdf',
          charset: 'binary',
          publishedAt: null,
        };
      } catch {
        throw new AfError('INVALID_INPUT', 'PDF text extraction failed; fetch an HTML version of the document instead');
      } finally {
        await parser?.destroy().catch(() => undefined);
      }
    } else {
      if (/image|video|audio|zip|octet-stream/i.test(contentType)) {
        throw new AfError('INVALID_INPUT', `unsupported source content type: ${contentType}`);
      }
      doc = extractDocument(res.bytes, contentType, res.finalUrl);
    }
    const text = doc.text;
    if (!text.trim()) throw new AfError('INVALID_INPUT', 'source contains no extractable text');
    const focus = (input.focus ?? []).map((f) => f.trim()).filter(Boolean);
    const fetchedAt = nowIso();
    const blob = this.blobs.putText(text);
    const displayName = doc.title || new URL(res.finalUrl).hostname;
    const meta = {
      url: res.finalUrl,
      requestedUrl: rawUrl,
      title: displayName,
      fetchedAt,
      contentType,
      sourceFormat: isPdf ? 'pdf' : 'html',
      charset: doc.charset,
      publishedAt: doc.publishedAt,
      chars: text.length,
      focus,
      digest: blob.digest,
    };

    const existingVersion = input.refresh ? undefined : this.db.read((db) =>
      db
        .prepare(
          `SELECT id, name FROM artifact_versions
            WHERE task_id=? AND kind='web_source' AND blob_digest=? AND json_extract(meta,'$.url')=?
              AND json_extract(meta,'$.fetchedAt')>=?
            ORDER BY created_at DESC LIMIT 1`,
        )
        .get(execution.task_id, blob.digest, res.finalUrl, new Date(Date.now() - this.config.web.cacheTtlSeconds * 1000).toISOString()),
    ) as { id: string; name: string } | undefined;

    const executionCreated = existingVersion
      ? { result: existingVersion.id }
      : await this.db.write(execution.task_id, 'web.fetched', (tx) => {
          const artifactId = newId('art');
          const versionId = newId('artv');
          tx.db
            .prepare("INSERT INTO artifacts (id, task_id, kind, name, current_version, created_at) VALUES (?, ?, 'web_source', ?, 1, ?)")
            .run(artifactId, execution.task_id, displayName.slice(0, 200), fetchedAt);
          tx.db
            .prepare(
              `INSERT INTO artifact_versions
                (id, artifact_id, task_id, version, kind, name, blob_digest, mime, size, created_by_execution_id, record_id, meta, created_at)
               VALUES (?, ?, ?, 1, 'web_source', ?, ?, 'text/plain; charset=utf-8', ?, ?, NULL, ?, ?)`,
            )
            .run(versionId, artifactId, execution.task_id, displayName.slice(0, 200), blob.digest, blob.size, execution.id, JSON.stringify(meta), fetchedAt);
          tx.audit({
            type: 'web.fetched',
            executionId: execution.id,
            actor: { type: 'agent', id: execution.id, role: execution.role },
            payload: {
              artifactVersionId: versionId,
              url: res.finalUrl,
              requestedUrl: rawUrl,
              title: displayName,
              chars: text.length,
              digest: blob.digest,
              focus,

            },
          });
          return versionId;
        });
    if (existingVersion) {
      await this.db.write(execution.task_id, 'web.fetched.reuse', (tx) => {
        tx.audit({
          type: 'web.fetched',
          executionId: execution.id,
          actor: { type: 'agent', id: execution.id, role: execution.role },
          payload: {
            artifactVersionId: existingVersion.id,
            url: res.finalUrl,
            title: existingVersion.name,
            chars: text.length,
            digest: blob.digest,
            focus,

            reused: true,
          },
        });
      });
    }

    const material = this.db.read((db) => db.prepare('SELECT * FROM artifact_versions WHERE id=?').get(executionCreated.result)) as MaterialRow;
    // A refresh records a new retrieval time even if content deduplication reuses a version.
    return this.readSource({ ...material, meta: JSON.stringify(meta) }, input, false);
  }

  private readSource(material: MaterialRow, input: WebFetchInput, cached: boolean): WebSourceResult {
    const meta = JSON.parse(material.meta);
    const text = this.blobs.read(material.blob_digest).toString('utf8');
    const page = documentPage(text, { ...input, maxChars: Math.min(input.maxChars ?? 24_000, this.config.web.maxFetchChars) });
    const evidence = page.chunks.map((chunk) => {
      const locator = { type: 'web' as const, url: meta.url, title: meta.title, format: meta.sourceFormat,
        startLine: chunk.startLine, endLine: chunk.endLine, startOffset: chunk.startOffset, endOffset: chunk.endOffset };
      const row = this.materials.ensureEvidence(material, { locator, quote: chunk.quote });
      return { evidenceId: row.id, locator, quote: chunk.quote };
    });
    return {
      sourceArtifactVersionId: material.id, url: input.url, finalUrl: meta.url, title: meta.title,
      fetchedAt: meta.fetchedAt, contentType: meta.contentType, charset: meta.charset, publishedAt: meta.publishedAt,
      offset: page.offset, nextOffset: page.nextOffset, cached, totalChars: page.totalChars,
      returnedChars: page.returnedChars, truncated: page.truncated, excerpt: page.excerpt, evidence,
    };
  }
}
