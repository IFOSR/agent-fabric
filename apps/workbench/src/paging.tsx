import { useEffect, useState } from 'react';
import type { RefObject } from 'react';

/* Paging: long evidence / audit / material lists render page by page so a tab
   stays responsive on tasks with hundreds of artifacts and audit events. */

export function usePaged<T>(items: T[], pageSize: number) {
  const [page, setPage] = useState(1);
  const pages = Math.max(1, Math.ceil(items.length / pageSize));
  const current = Math.min(page, pages);
  useEffect(() => {
    if (page > pages) setPage(pages);
  }, [page, pages]);
  return {
    page: current,
    pages,
    total: items.length,
    pageSize,
    setPage,
    slice: items.slice((current - 1) * pageSize, current * pageSize),
  };
}

export function Pager({
  page,
  pages,
  total,
  pageSize,
  onPage,
  anchor,
  unit = '条',
}: {
  page: number;
  pages: number;
  total: number;
  pageSize: number;
  onPage: (page: number) => void;
  anchor?: RefObject<HTMLElement | null>;
  unit?: string;
}) {
  if (total <= pageSize) return null;
  const go = (next: number) => {
    onPage(next);
    anchor?.current?.scrollIntoView({ behavior: 'smooth', block: 'start' });
  };
  return (
    <div className="pager">
      <span className="hint">共 {total} {unit} · 每页 {pageSize}</span>
      <div className="pager-controls">
        <button className="btn" disabled={page <= 1} onClick={() => go(1)}>首页</button>
        <button className="btn" disabled={page <= 1} onClick={() => go(page - 1)}>上一页</button>
        <span className="pager-page">{page} / {pages}</span>
        <button className="btn" disabled={page >= pages} onClick={() => go(page + 1)}>下一页</button>
        <button className="btn" disabled={page >= pages} onClick={() => go(pages)}>末页</button>
      </div>
    </div>
  );
}

