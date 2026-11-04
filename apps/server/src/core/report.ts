import type { ReportSectionInput } from '@af/contracts';
import { AfError } from '../util/errors';

export interface TemplateSection {
  key: string;
  title: string;
}

export function parseReportTemplate(template: string): TemplateSection[] {
  const sections: TemplateSection[] = [];
  for (const line of template.split(/\r?\n/)) {
    const match = /^##\s+(.+?)\s*\{#([a-zA-Z0-9_-]+)\}\s*$/.exec(line.trim());
    if (match) sections.push({ key: match[2], title: match[1] });
  }
  if (sections.length === 0) {
    throw new AfError('INTEGRITY', 'report template declares no sections (use "## 标题 {#key}")');
  }
  return sections;
}

export interface RenderFinding {
  id: string;
  key: string;
  title: string;
  statement: string;
  evidence: Array<{
    id: string;
    materialName: string;
    locator: Record<string, unknown>;
    quote: string;
    digest: string;
  }>;
}

export interface RenderedReport {
  markdown: string;
  requiredSections: TemplateSection[];
  missingSections: string[];
  warnings: string[];
}

/**
 * Render the report from the scenario template. A section can only be marked
 * "confirmed" when it cites at least one finding and every number it mentions
 * appears in the cited findings or their evidence quotes.
 */
export function renderReport(input: {
  template: string;
  title: string;
  taskTitle: string;
  taskId: string;
  generatedAt: string;
  reportVersion: number;
  sections: ReportSectionInput[];
  findings: Map<string, RenderFinding>;
  unresolved: string[];
}): RenderedReport {
  const requiredSections = parseReportTemplate(input.template);
  const requiredKeys = new Set(requiredSections.map((s) => s.key));
  for (const section of input.sections) {
    if (!requiredKeys.has(section.key)) {
      throw new AfError('INVALID_INPUT', `section "${section.key}" is not part of the report template`);
    }
  }
  const byKey = new Map(input.sections.map((s) => [s.key, s]));
  const missingSections: string[] = [];
  const warnings: string[] = [];
  const appendixFindings = new Map<string, RenderFinding>();

  const lines: string[] = [];
  lines.push(`# ${input.title}`);
  lines.push('');
  lines.push(`> 任务：${input.taskTitle} ｜ 任务ID：\`${input.taskId}\` ｜ 报告版本：v${input.reportVersion} ｜ 生成时间：${input.generatedAt}`);
  lines.push('> 本报告由 AF 托管执行生成；关键结论均可通过 findingId 追溯至材料版本与处理记录。');
  lines.push('');

  for (const templateSection of requiredSections) {
    lines.push(`## ${templateSection.title}`);
    lines.push('');
    const section = byKey.get(templateSection.key);
    if (!section || !section.body.trim()) {
      missingSections.push(templateSection.title);
      lines.push('（待补充：材料或分析尚未完成）');
      lines.push('');
      continue;
    }
    if (section.status !== 'pending' && section.findingIds.length === 0) {
      throw new AfError('INVALID_INPUT', `section "${section.key}" must cite at least one finding`);
    }
    const cited = section.findingIds.map((id) => {
      const finding = input.findings.get(id) ?? Array.from(input.findings.values()).find((f) => f.key === id);
      if (!finding) throw new AfError('INVALID_INPUT', `section "${section.key}" cites unknown finding ${id}`);
      appendixFindings.set(finding.id, finding);
      return finding;
    });
    if (section.status !== 'pending') {
      const sourceText = cited.map((f) => `${f.statement} ${f.evidence.map((e) => e.quote).join(' ')}`).join(' ');
      const numbers = extractNumbers(section.body).filter((n) => !sourceText.includes(n));
      if (numbers.length > 0) {
        throw new AfError(
          'INVALID_INPUT',
          `section "${section.key}" contains numbers without evidence: ${numbers.slice(0, 6).join(', ')}`,
        );
      }
    } else {
      warnings.push(`section "${section.key}" is marked pending`);
    }
    lines.push(section.body.trim());
    lines.push('');
    if (cited.length > 0) {
      lines.push(`依据：${cited.map((f) => `[${f.key}] ${f.title}`).join('；')}`);
      lines.push('');
    }
  }

  const unresolved = [...input.unresolved, ...missingSections.map((s) => `报告章节待补充：${s}`)];
  if (unresolved.length > 0) {
    lines.push('## 缺失材料与待确认事项');
    lines.push('');
    for (const item of unresolved) lines.push(`- ${item}`);
    lines.push('');
  }

  lines.push('## 依据附录');
  lines.push('');
  if (appendixFindings.size === 0) {
    lines.push('（本报告尚无已引用的结论依据）');
  } else {
    lines.push('| findingId | 结论 | 材料版本 | 位置 | 原文摘要 | 材料摘要 |');
    lines.push('|---|---|---|---|---|---|');
    for (const finding of appendixFindings.values()) {
      for (const ev of finding.evidence) {
        lines.push(
          `| ${finding.key} | ${escapeCell(finding.title)} | ${escapeCell(ev.materialName)} | ${escapeCell(locatorLabel(ev.locator))} | ${escapeCell(ev.quote.slice(0, 120))} | ${ev.digest.slice(0, 12)} |`,
        );
      }
    }
  }
  lines.push('');
  lines.push('---');
  lines.push('本报告为 AF 生成的初稿，须经授权人员复核确认后方可归档使用。');

  return {
    markdown: lines.join('\n'),
    requiredSections,
    missingSections,
    warnings,
  };
}

function extractNumbers(text: string): string[] {
  const out = new Set<string>();
  for (const match of text.matchAll(/\d+(?:\.\d+)?/g)) out.add(match[0]);
  return Array.from(out);
}

function locatorLabel(locator: Record<string, unknown>): string {
  if (locator.type === 'table') return `表格 第${locator.rowNumber}行`;
  if (locator.type === 'text') return `正文 第${locator.startLine}-${locator.endLine}行`;
  if (locator.type === 'web') return `网页 第${locator.startLine}-${locator.endLine}行 ${String(locator.url ?? '')}`;
  return JSON.stringify(locator).slice(0, 80);
}

function escapeCell(value: string): string {
  return value.replace(/\|/g, '\\|').replace(/\r?\n/g, ' ');
}
