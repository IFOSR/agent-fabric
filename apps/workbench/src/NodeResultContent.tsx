import { useEffect, useState } from 'react';
import { api } from './api';
import { Markdown } from './Markdown';

/** Fetch only when opened; historical result bodies never inflate the graph snapshot. */
export function NodeResultContent({ taskId, resultId }: { taskId: string; resultId: string }) {
  const [open, setOpen] = useState(false);
  const [preview, setPreview] = useState<{ markdown: string; notice?: string } | null>(null);
  const [error, setError] = useState('');
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    setPreview(null); setError('');
    api<{ markdown: string; notice?: string }>(`/api/tasks/${encodeURIComponent(taskId)}/results/${encodeURIComponent(resultId)}/preview`, { signal: controller.signal })
      .then(value => { if (!controller.signal.aborted) setPreview(value); })
      .catch(error => { if (!controller.signal.aborted) setError(error.message); });
    return () => controller.abort();
  }, [open, taskId, resultId, retry]);
  return <div className="node-content">
    <button className="btn" aria-expanded={open} onClick={() => setOpen(!open)}>{open ? '收起完整成果' : '查看完整成果'}</button>
    {open && <div className="node-content-body" aria-live="polite">
      {error ? <p role="alert">读取成果失败。<button className="link" onClick={() => setRetry(retry + 1)}>重试</button></p>
        : !preview ? <p className="hint">正在读取本步骤成果…</p>
        : <>{preview.notice && <p className="hint">{preview.notice}</p>}<Markdown text={preview.markdown} /></>}
    </div>}
  </div>;
}
