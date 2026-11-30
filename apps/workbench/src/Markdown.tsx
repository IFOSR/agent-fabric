import React, { type ReactNode } from 'react';

// Match the server's deliberately small, offline report-chart vocabulary.
// Do not allow arbitrary SVG markup or remotely fetched images in previews.
function safeChartUri(uri: string): boolean {
  if (!uri.startsWith('data:image/svg+xml,')) return false;
  try {
    const svg = decodeURIComponent(uri.slice('data:image/svg+xml,'.length));
    if (!svg.startsWith('<svg xmlns="http://www.w3.org/2000/svg" ') || svg.length > 100_000) return false;
    const allowed = /^<\/?(?:svg|rect|line|polyline|circle|text)(?:\s+(?:xmlns|viewBox|width|height|x|y|x1|y1|x2|y2|cx|cy|r|rx|fill|stroke|stroke-width|font-size|font-family|text-anchor|points)="[^"<>]*")*\s*\/?>$/;
    return Array.from(svg.matchAll(/<[^>]*>/g)).every(([tag]) => allowed.test(tag));
  } catch { return false; }
}

function inline(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  const pattern = /(\*\*[^*]+\*\*|`[^`]+`|\[[^\]]+\]\([^)]+\)|\*[^*]+\*)/g;
  let last = 0;
  let index = 0;
  for (const match of text.matchAll(pattern)) {
    const start = match.index ?? 0;
    if (start > last) nodes.push(text.slice(last, start));
    const token = match[0];
    const key = `${keyPrefix}-${index++}`;
    if (token.startsWith('**')) {
      nodes.push(<strong key={key}>{inline(token.slice(2, -2), key)}</strong>);
    } else if (token.startsWith('`')) {
      nodes.push(<code key={key}>{token.slice(1, -1)}</code>);
    } else if (token.startsWith('[')) {
      const link = /^\[([^\]]+)\]\(([^)]+)\)$/.exec(token);
      if (link && /^(https?:\/\/|\/)/.test(link[2])) {
        nodes.push(
          <a key={key} href={link[2]} target={link[2].startsWith('http') ? '_blank' : undefined} rel="noreferrer">
            {inline(link[1], key)}
          </a>,
        );
      } else {
        nodes.push(token);
      }
    } else if (token.startsWith('*')) {
      nodes.push(<em key={key}>{inline(token.slice(1, -1), key)}</em>);
    }
    last = start + token.length;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

function cells(line: string): string[] {
  let value = line.trim();
  if (value.startsWith('|')) value = value.slice(1);
  if (value.endsWith('|')) value = value.slice(0, -1);
  return value.split('|').map((cell) => cell.trim());
}

function isTableSeparator(line: string): boolean {
  return /^\s*\|?\s*:?-{2,}/.test(line) && line.includes('|');
}

function isBlockStart(line: string): boolean {
  return /^\s*(#{1,6}\s|```|>|[-*+]\s+|\d+\.\s+|---+\s*$)/.test(line);
}

export const Markdown = React.memo(function Markdown({ text, className = '' }: { text: string; className?: string }) {
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  const blocks: ReactNode[] = [];
  let paragraph: string[] = [];
  let key = 0;

  const flushParagraph = () => {
    if (paragraph.length === 0) return;
    const value = paragraph.join('\n');
    blocks.push(<p key={`p-${key++}`}>{inline(value, `p-${key}`)}</p>);
    paragraph = [];
  };

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.trim() === '') {
      flushParagraph();
      continue;
    }
    const chart = /^!\[([^\]]*)\]\((data:image\/svg\+xml,[^)]+)\)$/.exec(line.trim());
    if (chart) {
      flushParagraph();
      blocks.push(safeChartUri(chart[2])
        ? <div className="md-chart" key={`chart-${key++}`}><p className="md-chart-hint">可横向滑动查看完整图表</p><div className="md-chart-wrap" tabIndex={0} role="region" aria-label={`${chart[1] || '报告图表'}，可横向滚动`}><img className="md-report-chart" src={chart[2]} alt={chart[1] || '报告图表'} /></div></div>
        : <p key={`chart-${key++}`}>图表格式无效，请核对原始资料。</p>);
      continue;
    }
    if (line.trim().startsWith('```')) {
      flushParagraph();
      const lang = line.trim().slice(3).trim();
      const code: string[] = [];
      i++;
      while (i < lines.length && !lines[i].trim().startsWith('```')) {
        code.push(lines[i]);
        i++;
      }
      blocks.push(
        <pre key={`code-${key++}`}>
          <code data-lang={lang || undefined}>{code.join('\n')}</code>
        </pre>,
      );
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      flushParagraph();
      const level = heading[1].length;
      const Tag = (`h${Math.min(level + 2, 6)}` as keyof JSX.IntrinsicElements);
      blocks.push(<Tag key={`h-${key++}`}>{inline(heading[2], `h-${key}`)}</Tag>);
      continue;
    }
    if (/^\s*---+\s*$/.test(line)) {
      flushParagraph();
      blocks.push(<hr key={`hr-${key++}`} />);
      continue;
    }
    if (/^\s*>/.test(line)) {
      flushParagraph();
      const quote: string[] = [];
      while (i < lines.length && /^\s*>/.test(lines[i])) {
        quote.push(lines[i].replace(/^\s*>\s?/, ''));
        i++;
      }
      i--;
      blocks.push(<blockquote key={`q-${key++}`}>{inline(quote.join('\n'), `q-${key}`)}</blockquote>);
      continue;
    }
    if (line.includes('|') && i + 1 < lines.length && isTableSeparator(lines[i + 1])) {
      flushParagraph();
      const header = cells(line);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].includes('|') && lines[i].trim() !== '') {
        if (!isTableSeparator(lines[i])) rows.push(cells(lines[i]));
        i++;
      }
      i--;
      blocks.push(
        <div className="md-table-wrap" key={`table-${key++}`}>
          <table>
            <thead><tr>{header.map((cell, idx) => <th key={idx}>{inline(cell, `th-${idx}`)}</th>)}</tr></thead>
            <tbody>
              {rows.map((row, rowIndex) => (
                <tr key={rowIndex}>{header.map((_, idx) => <td key={idx}>{inline(row[idx] ?? '', `td-${rowIndex}-${idx}`)}</td>)}</tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }
    const listMatch = /^\s*([-*+]|\d+\.)\s+(.*)$/.exec(line);
    if (listMatch) {
      flushParagraph();
      const ordered = /^\d+\.$/.test(listMatch[1]);
      const items: string[] = [];
      while (i < lines.length) {
        const item = /^\s*([-*+]|\d+\.)\s+(.*)$/.exec(lines[i]);
        if (!item) break;
        items.push(item[2]);
        i++;
      }
      i--;
      const ListTag = ordered ? 'ol' : 'ul';
      blocks.push(
        <ListTag key={`list-${key++}`}>
          {items.map((item, idx) => <li key={idx}>{inline(item, `li-${idx}`)}</li>)}
        </ListTag>,
      );
      continue;
    }
    if (isBlockStart(line)) {
      flushParagraph();
    }
    paragraph.push(line);
  }
  flushParagraph();
  return <div className={`markdown ${className}`.trim()}>{blocks}</div>;
});
