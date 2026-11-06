import iconv from 'iconv-lite';
import { documentPage } from './document-page';
import { decode as decodeEntities } from 'html-entities';

export interface ExtractedDocument {
  title: string;
  text: string;
  contentType: string;
  charset: string;
  publishedAt: string | null;
}

export function detectCharset(contentType: string, buffer: Buffer): string {
  const fromHeader = /charset=["']?([\w-]+)/i.exec(contentType)?.[1];
  if (fromHeader) return normalizeCharset(fromHeader);
  const head = buffer.subarray(0, 4096).toString('latin1');
  const fromMeta =
    /<meta[^>]+charset=["']?([\w-]+)/i.exec(head)?.[1] ??
    /<meta[^>]+content=["'][^"']*charset=([\w-]+)/i.exec(head)?.[1];
  return normalizeCharset(fromMeta ?? 'utf-8');
}

function normalizeCharset(value: string): string {
  const lower = value.toLowerCase();
  if (['gb2312', 'gbk', 'gb18030'].includes(lower)) return 'gb18030';
  if (lower === 'utf8') return 'utf-8';
  return lower;
}

export function decodeBody(buffer: Buffer, contentType: string): { text: string; charset: string } {
  const charset = detectCharset(contentType, buffer);
  if (charset !== 'utf-8' && iconv.encodingExists(charset)) {
    return { text: iconv.decode(buffer, charset), charset };
  }
  const utf8 = buffer.toString('utf8');
  // Mojibake heuristic: many replacement chars means the page is not UTF-8.
  const replacements = (utf8.match(/\uFFFD/g) ?? []).length;
  if (replacements > Math.max(3, utf8.length * 0.001) && iconv.encodingExists('gb18030')) {
    return { text: iconv.decode(buffer, 'gb18030'), charset: 'gb18030' };
  }
  return { text: utf8, charset: 'utf-8' };
}

export function extractDocument(buffer: Buffer, contentType: string, finalUrl: string): ExtractedDocument {
  const { text, charset } = decodeBody(buffer, contentType);
  const isHtml = /html|xml/i.test(contentType) || /^\s*<!doctype html|^\s*<html/i.test(text.slice(0, 200));
  if (!isHtml) {
    const trimmed = text.trim();
    if (/json/i.test(contentType) || /^[[{]/.test(trimmed)) {
      try {
        return { title: finalUrl, text: JSON.stringify(JSON.parse(trimmed), null, 2), contentType, charset, publishedAt: null };
      } catch {
        /* keep raw text */
      }
    }
    return { title: finalUrl, text: normalizedLines(trimmed), contentType, charset, publishedAt: null };
  }

  const title = cleanText(
    /<meta[^>]+property=["']og:title["'][^>]+content=["']([^"']+)/i.exec(text)?.[1] ??
      /<title[^>]*>([\s\S]*?)<\/title>/i.exec(text)?.[1] ??
      finalUrl,
  );
  const publishedAt =
    /<meta[^>]+property=["']article:published_time["'][^>]+content=["']([^"']+)/i.exec(text)?.[1] ??
    /<meta[^>]+name=["'](?:pubdate|publishdate|date)["'][^>]+content=["']([^"']+)/i.exec(text)?.[1] ??
    null;

  let html = text
    .replace(/<!--[\s\S]*?-->/g, ' ')
    .replace(/<(script|style|noscript|svg|iframe|template|nav|footer|form)\b[\s\S]*?<\/\1>/gi, ' ')
    .replace(/<(br|hr)\s*\/?>/gi, '\n')
    .replace(/<\/(p|div|li|tr|h[1-6]|section|article|blockquote|pre|table|ul|ol|dd|dt)>/gi, '\n')
    .replace(/<(td|th)\b[^>]*>/gi, ' | ')
    .replace(/<[^>]+>/g, ' ');
  html = decodeEntities(html);
  return {
    title: title.slice(0, 200),
    text: normalizedLines(html),
    contentType,
    charset,
    publishedAt,
  };
}

function normalizedLines(input: string): string {
  return input
    .replace(/\r\n?/g, '\n')
    .replace(/[\t\f\v]+/g, ' ')
    .split('\n')
    .map((line) => line.replace(/[ \u00a0]{2,}/g, ' ').trim())
    .filter((line) => line.length > 0)
    .filter((line, idx, arr) => !(idx > 0 && line === arr[idx - 1]))
    .join('\n');
}

function cleanText(value: string): string {
  return decodeEntities(value.replace(/<[^>]+>/g, ' ')).replace(/\s+/g, ' ').trim();
}

export interface EvidenceChunk {
  startLine: number;
  endLine: number;
  quote: string;
}

/** Compatibility helper; production reads expose nextOffset through documentPage. */
export function selectChunks(text: string, focus: string[] | undefined,
  options: { maxChunks?: number; maxChars?: number; window?: number } = {}): EvidenceChunk[] {
  return documentPage(text, { focus, maxChars: options.maxChars }).chunks;
}
