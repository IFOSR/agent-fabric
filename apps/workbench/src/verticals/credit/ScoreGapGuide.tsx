import { Markdown } from '../../Markdown';
import type { DomainReviewDraft } from '../../types';

type Knowledge = DomainReviewDraft['editable']['knowledge'][number];
type Row = string[];
type Gap = { title: string; detail: string; ask: string; source: Knowledge; rows: Row[]; header: Row };

// Use the selected draft's tables, not a second copy of their thresholds.
function table(entry: Knowledge | undefined, columns: string[]) {
  const lines = entry?.text.split(/\r?\n/).map(l => l.trim()) ?? [];
  const cells = (l: string) => l.replace(/^\||\|$/g, '').split('|').map(c => c.trim());
  const start = lines.findIndex(l => l.startsWith('|') && columns.every((c, i) => cells(l)[i] === c));
  const rows: Row[] = [];
  if (start < 0) return { header: [], rows };
  for (let i = start + 2; i < lines.length && lines[i].startsWith('|'); i++) {
    const row = cells(lines[i]);
    if (/^\d+$/.test(row[0])) rows.push(row);
  }
  return { header: cells(lines[start]), rows };
}

function scoreGaps(entries: Knowledge[]): Gap[] {
  const financial = entries.find(k => k.id === 'K-PV-REF-FINANCIAL');
  const industry = entries.find(k => k.id === 'K-PV-REF-INDUSTRY');
  const ranking = entries.find(k => k.id === 'K-PV-REF-RANKING');
  const fin = table(financial, ['原件行号', '信号', '指标或事件', '原文阈值']);
  const ind = table(industry, ['原件行号', '指标', '频率', '单位原文']);
  const rank = table(ranking, ['原件行号', '维度', '项目', '说明']);
  const gaps: Gap[] = [];
  if (industry?.text.includes('端点是否归属未写明')) {
    const example = ind.rows.find(r => r[1].includes('光伏发电') && r[1].includes('累计同比'));
    const middle = ind.header.indexOf('中等');
    if (example && middle >= 0) gaps.push({ title: '行业指标正好等于分档线', source: industry, ...ind,
      detail: `第 ${example[0]} 行「${example[1].replaceAll(':', ' · ')}」的中等档分界为 ${example[middle]}${example[3]}。数值正好等于这条线时，原件没有写归哪一档。`,
      ask: '等于分档线时取哪一档？该做法适用于全部七项，还是只适用于指定指标？' });
  }
  const spi = ind.rows.find(r => r[1].includes('SPI') && r[3] === '0');
  if (industry && spi) gaps.push({ title: '光伏价格指数的单位写成了“0”', source: industry, header: ind.header, rows: [spi],
    detail: `行业表第 ${spi[0]} 行“${spi[1]}”的单位栏是“0”。这里指的是单位栏的原文，不是价格指数等于零。`,
    ask: '请明确采用哪个机构发布的指数、计量口径和月度平均方式，还是在核实前暂不评分。' });
  if (financial) {
    const strict = fin.rows.filter(r => /大于|小于/.test(r[3]) && !/等于|含/.test(r[3]));
    const example = strict.filter(r => r[2] === '资产负债率增长率').slice(0, 2);
    if (strict.length && financial.text.includes('端点未定义')) gaps.push({ title: '财务指标的等号归属', source: financial, header: fin.header, rows: strict,
      detail: example.length === 2 ? '以资产负债率增长率为例：' + example.map(r => `第 ${r[0]} 行${r[1]}为“${r[3]}”`).join('，') + '。两档相接时，等于分界值的情形没有覆盖。' : '若原文只写“大于”和“小于”，等于分界值时无法定档。',
      ask: '请指定指标、分界值及对应的风险档；若所有指标使用同一端点规则，可以只写一次。' });
    const turnover = fin.rows.filter(r => ['固定资产周转率','应收账款周转率'].includes(r[2]) && r[3]?.includes('%'));
    if (turnover.length) gaps.push({ title: '周转率用百分比还是次/年', source: financial, header: fin.header, rows: turnover,
      detail: [...new Set(turnover.map(r => r[2]))].map(name => `${name}原件写“${turnover.find(r => r[2] === name)![3]}”`).join('；') + '。按次/年算出的值不能直接对照这些百分比。',
      ask: '分别明确两项指标的单位和对应分档阈值；如要换算，请给出换算方式。' });
    const growth = fin.rows.filter(r => r[2]?.includes('增长率') && r[3]);
    if (growth.length && financial.text.includes('基期为负')) gaps.push({ title: '上期为负数时怎样算增长率', source: financial, header: fin.header, rows: growth,
      detail: '原件列出了增长率分档，却没有定义负基数的算法。例如净利润从 −100 万元变为 −50 万元，亏损收窄；分母取原值还是绝对值，会得到方向相反的增长率。',
      ask: '哪些指标在上期为负时不评分？若要评分，请给出公式和适用范围。' });
    const events = fin.rows.filter(r => r[2] && !r[3]);
    if (events.length && financial.text.includes('累计扣分尚待确认')) {
      const overlap = events.filter(r => ['当期净利润为负值','净利润连续两年为负'].includes(r[2]));
      gaps.push({ title: '多条风险信号同时命中怎样扣分', source: financial, header: fin.header, rows: events,
        detail: (overlap.length === 2 ? overlap.map(r => `第 ${r[0]} 行“${r[2]}”（${r[1]}）`).join('和') + '可能同时命中。' : '') + '原件列了各信号等级，但没有写清事件之间、事件与比率之间怎样合并扣分。',
        ask: '重复命中时累加、只取最高扣分，还是指定条目互斥？如有上限，请说明。' });
    }
  }
  if (ranking?.text.includes('并列名次处理原件未定义') && rank.rows.length) gaps.push({
    title: '并列排名跨档时怎样计分', source:ranking, header:rank.header, rows:rank.rows.filter(r => r[2] && r[2] !== '供应链模块：'),
    detail:'市场占有率等指标按排名分五档。若两家企业同分，恰好跨过分档线，原件没有规定两家应排在哪一档。',
    ask:'并列时使用相同名次、平均名次，还是暂不计分？请说明分档线上的处理方式。' });
  return gaps;
}

export function ScoreGapGuide({ entries }: { entries: Knowledge[] }) {
  const gaps = scoreGaps(entries);
  return <section className="score-gap-guide" aria-label="具体评分缺口">
    <h4>哪些情况还不能评分？</h4>
    {gaps.map(g => <article key={g.title}><h5>{g.title}</h5><p>{g.detail}</p><p><strong>需要你明确：</strong>{g.ask}</p>
      <details><summary>查看原文 · {g.source.title}（{g.rows.length} 行）</summary>
        <small>来源：{g.source.sourceRef || g.source.title}</small>
        <Markdown text={[g.header, g.header.map(() => '---'), ...g.rows].map(row => '| ' + row.join(' | ') + ' |').join('\n')} />
      </details>
    </article>)}
    {!gaps.length && <p>当前草稿未提供可按行定位的评分表。请核对以下关联资料。</p>}
    {entries.some(k => k.id === 'K-PV-SCORE-COMPLETENESS') && <details><summary>查看原件完整性与待确认事项</summary>
      <Markdown text={entries.find(k => k.id === 'K-PV-SCORE-COMPLETENESS')!.text} /></details>}
  </section>;
}
