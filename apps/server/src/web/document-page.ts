export interface DocumentPageOptions {
  offset?: number;
  maxChars?: number;
  focus?: string[];
}

/** Character offsets address the complete stored text, including long single lines. */
export function documentPage(text: string, options: DocumentPageOptions = {}) {
  const requestedOffset = Math.min(text.length, Math.max(0, Math.floor(options.offset ?? 0)));
  const maxChars = Math.max(1, Math.min(120_000, Math.floor(options.maxChars ?? 24_000)));
  let offset = requestedOffset;
  const terms = (options.focus ?? []).map((term) => term.trim().toLowerCase()).filter(Boolean);
  if (terms.length) {
    const lower = text.toLowerCase();
    const matches = terms.map((term) => lower.indexOf(term, requestedOffset)).filter((index) => index >= 0);
    if (matches.length) offset = Math.max(requestedOffset, Math.min(...matches) - Math.min(400, Math.floor(maxChars / 4)));
  }
  // Keep UTF-16 surrogate pairs intact so concatenated pages reproduce the document.
  if (offset > 0 && /[\uDC00-\uDFFF]/.test(text[offset] ?? '')) offset--;
  let end = Math.min(text.length, offset + maxChars);
  if (end < text.length && /[\uDC00-\uDFFF]/.test(text[end])) end--;
  if (end <= offset && offset < text.length) end = Math.min(text.length, offset + 2);
  const excerpt = text.slice(offset, end);
  const chunks: Array<{ startOffset: number; endOffset: number; startLine: number; endLine: number; quote: string }> = [];
  let line = 1 + (text.slice(0, offset).match(/\n/g)?.length ?? 0);
  for (let start = offset; start < end;) {
    let stop = Math.min(end, start + 4000);
    if (stop < end && /[\uDC00-\uDFFF]/.test(text[stop])) stop--;
    const quote = text.slice(start, stop);
    const endLine = line + (quote.match(/\n/g)?.length ?? 0);
    chunks.push({ startOffset: start, endOffset: stop, startLine: line, endLine, quote });
    line = endLine;
    start = stop;
  }
  return { offset, nextOffset: end < text.length ? end : null, totalChars: text.length, returnedChars: excerpt.length, truncated: offset > 0 || end < text.length, excerpt, chunks };
}
