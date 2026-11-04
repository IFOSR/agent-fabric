import { describe, expect, it } from 'vitest';
import iconv from 'iconv-lite';
import { extractDocument, selectChunks } from '../src/web/extract';
import { parseBingResults } from '../src/web/search';
import { isPublicIp } from '../src/web/ssrf';

describe('public web extraction', () => {
  it('decodes GBK pages and picks focused evidence windows with line numbers', () => {
    const html = `<html><head><meta charset="gb2312"><title>年度报告</title></head><body>
      <script>var noise = 1;</script>
      <h1>宁德时代 2024 年年度报告</h1>
      <p>主要会计数据如下。</p>
      <table><tr><td>营业收入（千元）</td><td>362,012,554</td></tr>
      <tr><td>归属于上市公司股东的净利润（千元）</td><td>50,744,682</td></tr></table>
      <p>其他无关段落。</p>
      <p>资产负债率 65.24%。</p>
    </body></html>`;
    const buffer = iconv.encode(html, 'gb18030');
    const doc = extractDocument(buffer, 'text/html; charset=gb2312', 'https://example.com/report');
    expect(doc.title).toBe('年度报告');
    expect(doc.text).toContain('362,012,554');
    expect(doc.text).not.toContain('var noise');
    const chunks = selectChunks(doc.text, ['营业收入', '资产负债率']);
    expect(chunks.length).toBeGreaterThan(0);
    expect(chunks.some((c) => c.quote.includes('362,012,554'))).toBe(true);
    expect(chunks.some((c) => c.quote.includes('65.24%'))).toBe(true);
    expect(chunks[0].startLine).toBeGreaterThan(0);
  });

  it('parses Bing result blocks and decodes redirect URLs', () => {
    const target = 'https://money.finance.sina.com.cn/corp/view/vCB_AllBulletinDetail.php?stockid=300750&id=10785990';
    const encoded = Buffer.from(target).toString('base64url');
    const html = `<li class="b_algo"><h2><a href="https://www.bing.com/ck/a?u=a1${encoded}">宁德时代 2024 年年度报告</a></h2><div class="b_caption"><p>年报正文与财务数据</p></div></li>`;
    const results = parseBingResults(html, 5);
    expect(results).toHaveLength(1);
    expect(results[0].url).toBe(target);
    expect(results[0].title).toContain('宁德时代');
    expect(results[0].snippet).toContain('年报正文');
  });

  it('blocks private and loopback destinations', () => {
    expect(isPublicIp('127.0.0.1')).toBe(false);
    expect(isPublicIp('10.0.0.1')).toBe(false);
    expect(isPublicIp('192.168.1.1')).toBe(false);
    expect(isPublicIp('169.254.169.254')).toBe(false);
    expect(isPublicIp('::1')).toBe(false);
    expect(isPublicIp('8.8.8.8')).toBe(true);
  });
});
