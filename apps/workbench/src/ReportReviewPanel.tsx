import { useState } from 'react';
import { currentReport, reviewSections } from './report-review';
import { roleLabel } from './components';
import type { Snapshot } from './types';

export function ReportReviewPanel({ snap, reviewer, busy, canOperate, onConfirm, onRequestChange, onEvidence }: {
  snap: Snapshot; reviewer: string; busy: boolean; canOperate: boolean;
  onConfirm: () => void; onRequestChange: () => void; onEvidence: () => void;
}) {
  const [downloadOpen, setDownloadOpen] = useState(false);
  const current = currentReport(snap);
  if (!current) return null;
  const { version, state } = current;
  const sections = reviewSections(snap);
  const missing = version.meta?.missingSections as string[] | undefined;
  const outstanding = sections.filter((section) => section.pending).length + (missing?.length ?? 0);
  const stopped = ['STOPPED', 'STOPPING'].includes(snap.task.status);
  const main = [...snap.executions].reverse().find((execution) => execution.role === 'main');
  const mainUnavailable = main && (main.cleanupState === 'RELEASED' || ['FAILED', 'UNKNOWN', 'STOPPED'].includes(main.status));
  const pending = state === 'pending' && !stopped;
  return <section className="report-review-detail" aria-label="报告复核内容">
    <div className="panel-head">
      <div><span className={`pill tone-${state === 'confirmed' ? 'ok' : 'warn'}`}>{stopped ? '任务已停止' : state === 'superseded' ? '等待新版报告' : state === 'confirmed' ? '报告已复核' : '需要用户复核'}</span>
        <h3>{version.name}</h3>
        <p className="hint">报告 v{version.version} · {new Date(version.createdAt).toLocaleString('zh-CN')}</p></div>
      <div className="option-row">
        <div className="download-control">
          <button className="btn" type="button" onClick={() => setDownloadOpen((open) => !open)} aria-haspopup="menu" aria-expanded={downloadOpen}>
            {state === 'superseded' ? '查看旧版报告' : '打开报告全文'}
          </button>
          {downloadOpen && (
            <div className="download-menu" role="menu">
              <a role="menuitem" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}`} target="_blank" rel="noreferrer" onClick={() => setDownloadOpen(false)}>
                <span>Markdown</span><small>.md</small>
              </a>
              <a role="menuitem" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}?format=pdf`} target="_blank" rel="noreferrer" onClick={() => setDownloadOpen(false)}>
                <span>PDF</span><small>.pdf</small>
              </a>
            </div>
          )}
        </div>
      </div>
    </div>
    <div className="review-responsibility"><strong>复核责任：{reviewer}</strong><span>有任务操作权限的协作者也可确认；专业 Agent 的分项结果由主 Agent 验收。</span></div>
    {state === 'superseded' ? <p className="review-callout">你已提出新的修改要求，旧版报告不再等待确认。主 Agent 需要完成修订并生成新版本，届时这里会更新复核内容。{mainUnavailable && ' 当前主会话已释放，可在对话中发送继续处理的要求以恢复执行。'}</p> : <>
      <p className="review-callout">请核对报告的主体与期间口径、关键数字及证据、风险与建议，并判断待补充事项是否影响使用。{outstanding > 0 && <strong> 当前有 {outstanding} 个章节待补充或缺失，请重点检查。</strong>}章节中的“已有依据”表示 Agent 已引用证据，仍需用户复核。</p>
      {sections.length === 0 && <p className="hint">该版本没有章节索引，请打开报告全文逐项核对。</p>}
      <div className="review-section-list">
        {sections.map((section) => <details className="review-section" key={section.key}>
          <summary><span>{section.title}</span><span className={`pill tone-${section.pending ? 'warn' : 'neutral'}`}>{section.pending ? '待补充，需关注' : state === 'confirmed' ? '已复核' : '已有依据，待核对'}</span><span className="hint">{section.findings.length} 条结论 · 展开核对</span></summary>
          <div className="review-section-body">
            <p className="hint">{section.nodes.length ? `关联执行步骤：${section.nodes.map((node) => node.title).join('、')}` : '来源见下方结论的产出 Agent；当前计划未关联到具体执行节点。'}</p>
            {section.findings.length === 0 && <p>本章节没有关联结论，请结合报告正文检查缺失事项及其影响。</p>}
            {section.missingFindings > 0 && <p className="review-callout">有 {section.missingFindings} 条引用未在当前视图中找到，请查看报告全文及依据。</p>}
            {section.findings.map((finding) => <article className="review-finding" key={finding.id}>
              <div><strong>{finding.title}</strong><span className="pill tone-neutral">产出：{roleLabel(finding.role)}</span></div>
              <p>{finding.statement}</p>
              {finding.evidence.length > 0 ? <details><summary>核对证据原文（{finding.evidence.length} 条）</summary>
                {finding.evidence.map((evidence) => <blockquote key={evidence.id}><strong>{evidence.materialName}</strong><p>{evidence.quote}</p>
                  {evidence.locator?.startLine && <span className="hint">第 {evidence.locator.startLine}–{evidence.locator.endLine} 行</span>}
                  {/^https?:\/\//i.test(evidence.locator?.url ?? '') && <a href={evidence.locator.url} target="_blank" rel="noreferrer">打开来源</a>}
                </blockquote>)}</details> : <p className="hint">当前视图没有可展开的证据，请查看报告与完整依据。</p>}
            </article>)}
          </div>
        </details>)}
      </div>
      {Boolean(missing?.length) && <p className="review-callout">报告缺失章节：{missing!.join('、')}</p>}
    </>}
    <div className="option-row">
      <button className="btn" onClick={onEvidence}>查看完整依据与交付</button>
      {pending && <><button className="btn primary" disabled={busy || !canOperate} onClick={onConfirm}>确认报告无误</button>
        <button className="btn" disabled={busy || !canOperate} onClick={onRequestChange}>要求修改</button></>}
    </div>
    {pending && <p className="hint">确认后将报告标记为已复核交付；要求修改后进入新一轮处理。{!canOperate && ' 当前身份只读，请由有任务操作权限的复核人处理。'}</p>}
  </section>;
}
