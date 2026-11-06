import { decode as decodeEntities } from 'html-entities';
import { safeFetch } from './ssrf';
import { AfError } from '../util/errors';

export interface SearchResult {
  title: string;
  url: string;
  snippet: string;
  rank: number;
}

export interface SearchOptions {
  limit: number;
  page?: number;
  timeoutMs: number;
  maxBytes: number;
}

/**
 * Public-web discovery through Bing's HTML endpoint. No API key is required,
 * but the endpoint is best-effort: AF records the query and the URLs it saw so
 * the research process remains reviewable even when a provider changes layout.
 */
export async function searchWeb(query: string, options: SearchOptions): Promise<SearchResult[]> {
  const q = query.trim();
  if (!q) throw new AfError('INVALID_INPUT', 'search query is empty');
  const url = `https://www.bing.com/search?${new URLSearchParams({
    q,
    count: String(Math.max(1, Math.min(options.limit, 50))),
    first: String(((options.page ?? 1) - 1) * options.limit + 1),
    setlang: 'zh-cn',
    cc: 'cn',
  })}`;
  const res = await safeFetch(url, {
    timeoutMs: options.timeoutMs,
    maxBytes: options.maxBytes,
    headers: { accept: 'text/html,application/xhtml+xml' },
  });
  if (res.status >= 400) throw new AfError('INVALID_INPUT', `search provider returned HTTP ${res.status}`);
  return parseBingResults(res.bytes.toString('utf8'), options.limit).map((result) => ({ ...result, rank: result.rank + ((options.page ?? 1) - 1) * options.limit }));
}

export function parseBingResults(html: string, limit: number): SearchResult[] {
  const results: SearchResult[] = [];
  const seen = new Set<string>();
  const blockRe = /<li class="b_algo"[\s\S]*?<\/li>/g;
  for (const block of html.match(blockRe) ?? []) {
    const anchor = /<h2[^>]*>\s*<a[^>]*href="([^"]+)"[^>]*>([\s\S]*?)<\/a>/i.exec(block);
    if (!anchor) continue;
    const resolved = resolveBingUrl(decodeEntities(anchor[1]));
    if (!resolved || seen.has(resolved)) continue;
    const title = stripTags(anchor[2]);
    const snippetMatch = /<p[^>]*>([\s\S]*?)<\/p>/i.exec(block);
    const snippet = snippetMatch ? stripTags(snippetMatch[1]).slice(0, 500) : '';
    seen.add(resolved);
    results.push({ title: title.slice(0, 200), url: resolved, snippet, rank: results.length + 1 });
    if (results.length >= limit) break;
  }
  return results;
}

function resolveBingUrl(href: string): string | null {
  try {
    const url = new URL(href);
    if (url.hostname.endsWith('bing.com') && url.pathname.startsWith('/ck/a')) {
      const encoded = url.searchParams.get('u');
      if (encoded?.startsWith('a1')) {
        const decoded = Buffer.from(encoded.slice(2), 'base64url').toString('utf8');
        if (/^https?:\/\//.test(decoded)) return decoded;
      }
      return null;
    }
    if (!['http:', 'https:'].includes(url.protocol)) return null;
    return url.toString();
  } catch {
    return null;
  }
}

function stripTags(value: string): string {
  return decodeEntities(value.replace(/<[^>]+>/g, ' ')).replace(/\s+/g, ' ').trim();
}
