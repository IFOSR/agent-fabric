import { useRef } from 'react';

export function ReportDownload({ taskId, versionId, label = '下载报告' }: { taskId: string; versionId: string; label?: string }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const base = `/api/tasks/${taskId}/artifacts/${versionId}`;
  return <>
    <button className="btn" type="button" onClick={(event) => { event.stopPropagation(); dialog.current?.showModal(); }}>{label}</button>
    <dialog className="report-download-dialog" ref={dialog} aria-label="选择报告下载格式" onClick={(event) => { event.stopPropagation(); if (event.target === dialog.current) dialog.current.close(); }}>
      <div className="panel-head"><h3>选择报告格式</h3><button className="btn" type="button" aria-label="关闭下载选择" onClick={() => dialog.current?.close()}>关闭</button></div>
      <p className="hint">两种格式对应同一报告版本，按该版本原有内容导出。</p>
      <div className="report-format-options">
        <a href={`${base}?format=pdf`} onClick={() => dialog.current?.close()}><strong>PDF</strong><span>排版阅读与打印</span><small>.pdf · 固定版式</small></a>
        <a href={`${base}?format=md`} onClick={() => dialog.current?.close()}><strong>原生 Markdown</strong><span>编辑、归档与复用</span><small>.md · 保留原文与图表数据，图形需阅读器支持内嵌 SVG</small></a>
      </div>
    </dialog>
  </>;
}
