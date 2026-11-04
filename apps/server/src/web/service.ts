import type { AfConfig } from '../config';
import type { Db } from '../db/db';
import type { BlobStore } from '../storage/store';
import type { MaterialService } from '../core/materials';
import type { ExecutionRow } from '../core/auth';
import { newId, nowIso } from '../util/ids';
import { AfError } from '../util/errors';
import { safeFetch } from './ssrf';
import { extractDocument, selectChunks } from './extract';
import { PDFParse } from 'pdf-parse';
import { searchWeb, type SearchResult } from './search';

export interface WebSearchInput {
  query: string;
  limit?: number;
}

export interface WebFetchInput {
  url: string;
  focus?: string[];
  maxChars?: number;
}

export interface WebSourceResult {
  sourceArtifactVersionId: string;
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

  private assertBudget(execution: ExecutionRow, kind: 'search' | 'fetch'): void {
    const tool = kind === 'search' ? 'af.web_search' : 'af.web_fetch';
    const read = (sql: string, ...params: unknown[]) =>
      (this.db.read((db) => db.prepare(sql).get(...params)) as { n: number }).n;
    const perExecution = read('SELECT COUNT(*) AS n FROM tool_calls WHERE execution_id=? AND tool_name=?', execution.id, tool);
    const perTask = read('SELECT COUNT(*) AS n FROM tool_calls WHERE task_id=? AND tool_name=?', execution.task_id, tool);
    const lim = this.config.web;
    const execLimit = kind === 'search' ? lim.maxSearchesPerExecution : lim.maxFetchesPerExecution;
    const taskLimit = kind === 'search' ? lim.maxSearchesPerTask : lim.maxFetchesPerTask;
    if (perExecution > execLimit || perTask > taskLimit) {
      throw new AfError(
        'LIMIT_EXCEEDED',
        `web ${kind} budget exhausted for this execution (${perExecution}/${execLimit}); submit the evidence you already have and list remaining questions as unresolved`,
      );
    }
  }

  async search(execution: ExecutionRow, input: WebSearchInput): Promise<{ query: string; results: SearchResult[]; searchedAt: string }> {
    this.assertBudget(execution, 'search');
    const query = input.query?.trim();
    if (!query) throw new AfError('INVALID_INPUT', 'search query is required');
    const limit = Math.max(1, Math.min(input.limit ?? this.config.web.maxResults, 10));
    const results = await searchWeb(query, {
      limit,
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
          query,
          resultCount: results.length,
          results: results.map((r) => ({ title: r.title, url: r.url })),
        },
      });
    });
    return { query, results, searchedAt };
  }

  async fetch(execution: ExecutionRow, input: WebFetchInput): Promise<WebSourceResult> {
    this.assertBudget(execution, 'fetch');
    const rawUrl = input.url?.trim();
    if (!rawUrl) throw new AfError('INVALID_INPUT', 'url is required');
    const res = await safeFetch(rawUrl, {
      timeoutMs: this.config.web.fetchTimeoutMs,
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
          text: parsed.text.slice(0, 2_000_000),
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
    if (text.trim().length < 80) throw new AfError('INVALID_INPUT', 'source contains too little extractable text');
    const focus = (input.focus ?? []).map((f) => f.trim()).filter(Boolean).slice(0, 12);
    const chunks = selectChunks(text, focus, {
      maxChunks: 24,
      maxChars: Math.min(input.maxChars ?? 12_000, this.config.web.maxFetchChars),
    });
    if (chunks.length === 0) throw new AfError('INVALID_INPUT', 'no extractable excerpts in source');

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

    const existingVersion = this.db.read((db) =>
      db
        .prepare(
          `SELECT id, name FROM artifact_versions
            WHERE task_id=? AND kind='web_source' AND blob_digest=? AND json_extract(meta,'$.url')=?
            ORDER BY created_at LIMIT 1`,
        )
        .get(execution.task_id, blob.digest, res.finalUrl),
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
              chunks: chunks.length,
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
            chunks: chunks.length,
            reused: true,
          },
        });
      });
    }

    const pseudoMaterial = {
      id: executionCreated.result,
      task_id: execution.task_id,
      name: displayName,
      blob_digest: blob.digest,
      mime: 'text/plain',
      size: blob.size,
    } as any;
    const evidence = chunks.map((chunk) => {
      const row = this.materials.ensureEvidence(pseudoMaterial, {
        locator: {
          type: 'web',
          format: isPdf ? 'pdf' : 'html',
          url: res.finalUrl,
          title: displayName,
          startLine: chunk.startLine,
          endLine: chunk.endLine,
        },
        quote: chunk.quote,
      });
      return {
        evidenceId: row.id,
        locator: { type: 'web' as const, url: res.finalUrl, title: displayName, startLine: chunk.startLine, endLine: chunk.endLine },
        quote: chunk.quote,
      };
    });

    const excerpt = chunks.map((c) => c.quote).join('\n\n---\n\n');
    return {
      sourceArtifactVersionId: executionCreated.result,
      url: rawUrl,
      finalUrl: res.finalUrl,
      title: displayName,
      fetchedAt,
      contentType,
      charset: doc.charset,
      publishedAt: doc.publishedAt,
      totalChars: text.length,
      returnedChars: excerpt.length,
      truncated: excerpt.length < text.length,
      excerpt,
      evidence,
    };
  }
}
