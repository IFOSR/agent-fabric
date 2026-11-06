import dns from 'node:dns/promises';
import net from 'node:net';
import { AfError } from '../util/errors';

/** Reject non-public destinations to keep the web tool from being an SSRF proxy. */
export async function assertPublicHttpUrl(raw: string): Promise<URL> {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new AfError('INVALID_INPUT', `invalid URL: ${raw}`);
  }
  if (!['http:', 'https:'].includes(url.protocol)) {
    throw new AfError('FORBIDDEN', 'only http/https URLs are allowed');
  }
  if (url.username || url.password) throw new AfError('FORBIDDEN', 'URLs with credentials are not allowed');
  const host = url.hostname.toLowerCase();
  if (host === 'localhost' || host.endsWith('.localhost') || host.endsWith('.local')) {
    throw new AfError('FORBIDDEN', 'local hostnames are not allowed');
  }
  if (net.isIP(host)) {
    if (!isPublicIp(host)) throw new AfError('FORBIDDEN', `private/loopback address blocked: ${host}`);
    return url;
  }
  let records: Array<{ address: string; family: number }>;
  try {
    records = await dns.lookup(host, { all: true, verbatim: true });
  } catch {
    throw new AfError('INVALID_INPUT', `cannot resolve host: ${host}`);
  }
  if (records.length === 0 || records.some((r) => !isPublicIp(r.address))) {
    throw new AfError('FORBIDDEN', `host resolves to a private address: ${host}`);
  }
  return url;
}

export function isPublicIp(address: string): boolean {
  if (net.isIPv4(address)) {
    const parts = address.split('.').map(Number);
    const [a, b] = parts;
    if (a === 0 || a === 10 || a === 127) return false;
    if (a === 169 && b === 254) return false;
    if (a === 172 && b >= 16 && b <= 31) return false;
    if (a === 192 && b === 168) return false;
    if (a === 100 && b >= 64 && b <= 127) return false;
    if (a >= 224) return false;
    if (a === 198 && (b === 18 || b === 19)) return false;
    return true;
  }
  if (net.isIPv6(address)) {
    const lower = address.toLowerCase();
    if (lower === '::1' || lower === '::') return false;
    if (lower.startsWith('fc') || lower.startsWith('fd')) return false;
    if (/^fe[89ab]/.test(lower)) return false;
    if (lower.startsWith('::ffff:')) return isPublicIp(lower.slice('::ffff:'.length));
    return true;
  }
  return false;
}

/** Fetch with manual redirects so every hop is re-validated against SSRF rules. */
async function fetchAttempt(
  rawUrl: string,
  options: { timeoutMs: number; maxBytes: number; maxPdfBytes?: number; headers?: Record<string, string> },
): Promise<{ finalUrl: string; bytes: Buffer; contentType: string; status: number }> {
  let current = rawUrl;
  for (let hop = 0; hop < 5; hop++) {
    const url = await assertPublicHttpUrl(current);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), options.timeoutMs);
    try {
      const res = await fetch(url, {
        redirect: 'manual',
        signal: controller.signal,
        headers: {
          'user-agent':
            options.headers?.['user-agent'] ??
            'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0 Safari/537.36',
          'accept-language': 'zh-CN,zh;q=0.9,en;q=0.8',
          accept: 'text/html,application/xhtml+xml,application/json,text/plain;q=0.9,*/*;q=0.5',
          ...(options.headers ?? {}),
        },
      });
      if ([301, 302, 303, 307, 308].includes(res.status)) {
        const location = res.headers.get('location');
        if (!location) throw new AfError('INTEGRITY', 'redirect without Location header');
        await res.body?.cancel();
        current = new URL(location, url).toString();
        continue;
      }
      const contentType = res.headers.get('content-type') ?? '';
      const maxBytes = (/pdf/i.test(contentType) || /\.pdf$/i.test(url.pathname)) ? options.maxPdfBytes ?? options.maxBytes : options.maxBytes;
      if ([408, 429, 500, 502, 503, 504].includes(res.status)) {
        await res.body?.cancel();
        return { finalUrl: url.toString(), bytes: Buffer.alloc(0), contentType, status: res.status };
      }
      if (!res.body) throw new AfError('INTEGRITY', 'empty response body');
      const chunks: Buffer[] = [];
      let total = 0;
      const reader = res.body.getReader();
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        total += value.byteLength;
        if (total > maxBytes) {
          await reader.cancel();
          throw new AfError('LIMIT_EXCEEDED', `response exceeds ${maxBytes} bytes`);
        }
        chunks.push(Buffer.from(value));
      }
      return { finalUrl: url.toString(), bytes: Buffer.concat(chunks), contentType, status: res.status };
    } catch (err) {
      if (err instanceof AfError) throw err;
      const message = (err as Error).name === 'AbortError' ? `fetch timeout after ${options.timeoutMs}ms` : (err as Error).message;
      throw new AfError('INVALID_INPUT', `fetch failed: ${message}`);
    } finally {
      clearTimeout(timer);
    }
  }
  throw new AfError('INVALID_INPUT', 'too many redirects');
}

/** Retry transient network failures; each attempt still validates every redirect. */
export async function safeFetch(rawUrl: string, options: { timeoutMs: number; maxBytes: number; maxPdfBytes?: number; headers?: Record<string, string> }) {
  for (let attempt = 0; ; attempt++) {
    try {
      const result = await fetchAttempt(rawUrl, options);
      if (![408, 429, 500, 502, 503, 504].includes(result.status) || attempt >= 2) return result;
    } catch (err) {
      if (!(err instanceof AfError) || !err.message.startsWith('fetch failed:') || attempt >= 2) throw err;
    }
    await new Promise((resolve) => setTimeout(resolve, 500 * 2 ** attempt));
  }
}
