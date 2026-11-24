import { useEffect, useRef, useState, type ReactNode } from "react";
import { api, uploadMaterial } from "./api";
import { Markdown } from "./Markdown";
import { metricDisplayName } from "./domain-metric-labels";
import type { Snapshot } from "./types";

type Material = {
  id: string;
  title: string;
  originalName: string;
  versionId: string;
  version: number;
  versionCount: number;
  source: string;
  sourceLabel: string;
  sourceUrl?: string;
  authority?: string;
  usage: string;
  adoptedVersion?: number;
  adoptedVersions: number[];
  metric?: string;
  period?: string;
  size: number;
  at: string;
};
type Overview = {
  cursor: number;
  delivery?: { id: string; title: string; status: string; at: string };
  counts: Array<{ source: string; usage: string; count: number }>;
  items: Material[];
  total: number;
  offset: number;
  pageSize: number;
  limitations: Array<{ id: string; title: string; items: string[] }>;
  gaps: Array<{ title: string; detail: string }>;
  pendingRequests: number;
  authorityPolicy: {
    primaryHosts: string[];
    nonEvidenceHosts: string[];
    primaryDocTypes: string[];
    materialDefault: string;
  };
};
type Version = {
  id: string;
  version: number;
  at: string;
  size: number;
  mime: string;
  digest: string;
};
type Detail = {
  id: string;
  title: string;
  originalName: string;
  sourceLabel: string;
  sourceUrl?: string;
  author: string;
  canReplace: boolean;
  latestVersion: number;
  selected: Version;
  versions: Version[];
  usage: Array<{
    id: string;
    version: number;
    adopted: boolean | number;
    active_count: number;
    history_count: number;
  }>;
  adopted: Array<{
    deliveryId: string;
    deliveryTitle: string;
    at: string;
    current: boolean;
    statement: string;
    sections: Array<{ index: number; title: string }>;
    quotes: Array<{
      id: string;
      quote: string;
      locator: Record<string, unknown>;
    }>;
  }>;
  analysis: Array<{
    id: string;
    title: string;
    statement: string;
    state: string;
  }>;
  analysisTruncated: boolean;
  read?: { state: string; error?: string; completed_at: string };
  assumption?: {
    rationale: string;
    limitations: string;
    approvedByUser: boolean;
    claim?: {
      metric: string;
      value: number;
      unit: string;
      period: string;
      scope: string;
    };
  };
  parameter?: {
    rationale: string;
    purpose: string;
    approvedByUser: boolean;
    sourceQuote: string;
    sourceRef: string;
    claim?: {
      metric: string;
      value: number;
      unit: string;
      period: string;
      scope: string;
    };
  };
  authority?: string;
  notices: string[];
};
const usageLabels: Record<string, string> = {
  adopted: "任务成果采用",
  analysis: "分析中有引用",
  history: "仅历史结论引用",
  unused: "尚无引用记录",
};
const when = (s: string) =>
  s ? new Date(s).toLocaleString("zh-CN", { hour12: false }) : "未记录时间";
const size = (n: number) =>
  n < 1024
    ? `${n} B`
    : n < 1024 * 1024
      ? `${(n / 1024).toFixed(1)} KB`
      : `${(n / 1024 / 1024).toFixed(1)} MB`;
function host(url?: string) {
  try {
    return new URL(url || "").hostname;
  } catch {
    return "";
  }
}
function useRead<T>(
  url: string,
  active: boolean,
  revision: number,
  sharedCache?: Map<string, T>,
) {
  const localCache = useRef(new Map<string, T>()),
    [value, setValue] = useState<{ key: string; data: T } | null>(null),
    [error, setError] = useState(""),
    [retry, setRetry] = useState(0);
  const cache = sharedCache || localCache.current;
  const key = `${url}|${revision}|${retry}`;
  useEffect(() => {
    if (!active) return;
    const controller = new AbortController();
    setError("");
    const cached = cache.get(key);
    if (cached) {
      setValue({ key, data: cached });
      return;
    }
    api<T>(url, { signal: controller.signal })
      .then((data) => {
        if (!controller.signal.aborted) {
          cache.set(key, data);
          if (cache.size > 16) cache.delete(cache.keys().next().value!);
          setValue({ key, data });
        }
      })
      .catch((e) => {
        if (!controller.signal.aborted) setError(e.message || "读取失败");
      });
    return () => controller.abort();
  }, [key, active]);
  return {
    data: value?.key === key ? value.data : null,
    error,
    retry: () => setRetry((n) => n + 1),
  };
}
function ErrorState({ retry }: { retry: () => void }) {
  return (
    <p className="materials-error" role="alert">
      暂时无法读取。
      <button className="link" onClick={retry}>
        重新加载
      </button>
    </p>
  );
}
function Disclosure({
  title,
  children,
}: {
  title: ReactNode;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  return (
    <details
      className="materials-disclosure"
      onToggle={(e) => setOpen(e.currentTarget.open)}
    >
      <summary>{title}</summary>
      {open && children}
    </details>
  );
}

export function MaterialsWorkspace({
  snap,
  active,
  onDelivery,
  onQuestions,
  onRefresh,
}: {
  snap: Pick<Snapshot, "task" | "cursor" | "access">;
  active: boolean;
  onDelivery: (version?: string, section?: number) => void;
  onQuestions: () => void;
  onRefresh: () => void;
}) {
  const [search, setSearch] = useState(""),
    [query, setQuery] = useState(""),
    [source, setSource] = useState(""),
    [usage, setUsage] = useState(""),
    [offset, setOffset] = useState(0),
    [selected, setSelected] = useState(""),
    [upload, setUpload] = useState<{ id?: string; title?: string } | null>(
      null,
    ),
    [revision, setRevision] = useState(0),
    [notice, setNotice] = useState("");
  useEffect(() => {
    const timer = setTimeout(() => setQuery(search), 250);
    return () => clearTimeout(timer);
  }, [search]);
  const base = `/api/tasks/${encodeURIComponent(snap.task.id)}`;
  const params = new URLSearchParams({ offset: String(offset) });
  if (query) params.set("search", query);
  if (source) params.set("source", source);
  if (usage) params.set("usage", usage);
  const overview = useRead<Overview>(
    `${base}/materials/overview?${params}`,
    active,
    snap.cursor + revision,
  );
  const data = overview.data;
  const lastData = useRef<Overview | null>(null);
  if (data) lastData.current = data;
  const counts = data?.counts || lastData.current?.counts || [];
  const detailCache = useRef(new Map<string, Detail>());
  const canUpload = snap.access.permissions.includes("operate");
  if (!active) return null;
  return (
    <div className="tab-scroll">
      <div className="tab-inner materials-workspace">
        <header className="materials-page-head">
          <div>
            <h2>材料</h2>
            <p>汇总整个任务的原件与补充材料，保留历次版本，核对各份成果实际采用的内容。</p>
          </div>
          <div className="option-row">
            <button className="link" onClick={() => onDelivery()}>
              查看交付成果
            </button>
            {canUpload && (
              <button className="btn primary" onClick={() => setUpload({})}>
                上传材料
              </button>
            )}
          </div>
        </header>
        {notice && (
          <p className="materials-notice" role="status">
            {notice}
          </p>
        )}
        {data && (
          <>
            <section className="materials-overview-strip" aria-label="材料概览">
              <div>
                <strong>{counts.reduce((n, c) => n + c.count, 0)}</strong>
                <span>份任务材料</span>
              </div>
              <div>
                <strong>
                  {counts
                    .filter((c) => c.usage === "adopted")
                    .reduce((n, c) => n + c.count, 0)}
                </strong>
                <span>份被任务成果采用</span>
              </div>
              <div>
                <strong>
                  {counts
                    .filter((c) => c.source === "user")
                    .reduce((n, c) => n + c.count, 0)}
                </strong>
                <span>份用户提供</span>
              </div>
              <div>
                <strong>
                  {counts
                    .filter((c) => c.source === "generated")
                    .reduce((n, c) => n + c.count, 0)}
                </strong>
                <span>份 Agent 假设 / 工作文件</span>
              </div>
            </section>
            {data.delivery ? (
              <p className="materials-scope">
                采用状态汇总本任务全部交付及历史版本。最近交付：
                <button
                  className="link"
                  onClick={() => onDelivery(data.delivery?.id)}
                >
                  {data.delivery.title}
                </button>{" "}
                · {when(data.delivery.at)}
                {data.delivery.status === "NEEDS_REVIEW"
                  ? " · 本版需重新复核"
                  : ""}
                。列表显示最新材料版本；交付采用旧版时单独标明。
              </p>
            ) : (
              <p className="materials-scope">
                尚无交付成果，当前仅展示分析引用情况；引用记录不代表内容已核实。
              </p>
            )}
            {data.gaps?.length > 0 && (
              <section className="materials-generated">
                <h3>材料检查中待补充的项目</h3>
                {data.gaps.map((g, i) => (
                  <p key={i}>
                    <strong>{g.title}</strong> {g.detail}
                  </p>
                ))}
                {canUpload && (
                  <button className="btn" onClick={() => setUpload({})}>
                    补充材料
                  </button>
                )}
              </section>
            )}
            {data.pendingRequests > 0 && (
              <div className="materials-request">
                <strong>任务有 {data.pendingRequests} 项待答复请求</strong>
                <span>请核对请求原文；并非所有请求都需要补材料。</span>
                <button className="link" onClick={onQuestions}>
                  查看待答复内容
                </button>
              </div>
            )}
            {data.limitations.length > 0 && (
              <Disclosure
                title={`本版登记的资料缺口与适用限制 · ${data.limitations.length} 个模块`}
              >
                <p className="hint">
                  以下是成果保留的原始说明，包含资料缺口及使用边界，不是逐条确认清单。需要补充时可上传材料，并在对话中说明处理要求。
                </p>
                {data.limitations.map((item) => (
                  <Disclosure
                    key={item.id}
                    title={
                      <span>
                        {item.title}
                        <small> · {item.items.length} 项</small>
                      </span>
                    }
                  >
                    {item.items.map((v, i) => (
                      <div className="materials-limitation" key={i}>
                        <Markdown text={v} />
                      </div>
                    ))}
                  </Disclosure>
                ))}
              </Disclosure>
            )}
          </>
        )}
        <section className="materials-catalogue" aria-label="材料清单">
          <div className="materials-filters">
            <label className="materials-search">
              查找材料
              <input
                type="search"
                value={search}
                placeholder="名称、发布来源或内容说明"
                onChange={(e) => {
                  setSearch(e.target.value);
                  setOffset(0);
                }}
              />
            </label>
            <label>
              材料来源
              <select
                aria-label="材料来源"
                value={source}
                onChange={(e) => {
                  setSource(e.target.value);
                  setOffset(0);
                }}
              >
                <option value="">全部来源</option>
                <option value="user">用户提供</option>
                <option value="public">公开资料</option>
                <option value="generated">Agent 假设 / 工作文件</option>
                <option value="unknown">来源未记录</option>
              </select>
            </label>
            <label>
              采用情况
              <select
                aria-label="采用情况"
                value={usage}
                onChange={(e) => {
                  setUsage(e.target.value);
                  setOffset(0);
                }}
              >
                <option value="">全部 · 优先显示交付采用</option>
                {Object.entries(usageLabels).map(([key, label]) => (
                  <option key={key} value={key}>
                    {label}
                  </option>
                ))}
              </select>
            </label>
          </div>
          {overview.error ? (
            <ErrorState retry={overview.retry} />
          ) : !data ? (
            <p className="materials-loading" role="status">
              正在读取材料清单…
            </p>
          ) : (
            <>
              {data.items.length === 0 ? (
                <div className="empty">
                  {query || source || usage
                    ? "没有符合条件的材料，请调整筛选条件。"
                    : "还没有任务材料。可以上传原件，Agent 获取的公开资料也会保留在这里。"}
                </div>
              ) : (
                <div className="materials-list">
                  {data.items.map((item) => (
                    <article className="materials-row" key={item.id}>
                      <div className="materials-row-main">
                        <button
                          className="materials-title"
                          onClick={() => setSelected(item.id)}
                        >
                          {(item.metric && metricDisplayName(item.metric)) ||
                            item.title}
                        </button>
                        <div className="materials-row-meta">
                          <span>{item.sourceLabel}</span>
                          {item.period && <span>{item.period} 期</span>}
                          {item.sourceUrl && (
                            <span>{host(item.sourceUrl)}</span>
                          )}
                          {item.authority && (
                            <span>{item.authority} 级来源</span>
                          )}
                          <span>
                            第 {item.version} 版
                            {item.versionCount > 1
                              ? ` · 共 ${item.versionCount} 版`
                              : ""}
                          </span>
                          <span>{size(item.size)}</span>
                        </div>
                      </div>
                      <div className="materials-row-usage">
                        <span
                          className={`pill tone-${item.usage === "adopted" ? "ok" : "neutral"}`}
                        >
                          {usageLabels[item.usage]}
                        </span>
                        {item.adoptedVersions?.length > 1 ? (
                          <small>
                            交付采用第 {item.adoptedVersions.join("、")} 版
                          </small>
                        ) : item.adoptedVersion &&
                          item.adoptedVersion !== item.version ? (
                          <small>
                            交付采用第 {item.adoptedVersion} 版，最新为第{" "}
                            {item.version} 版
                          </small>
                        ) : item.usage === "adopted" ? (
                          <small>所用版本与最新版本一致</small>
                        ) : (
                          <small>{when(item.at)}</small>
                        )}
                      </div>
                      <button
                        className="link"
                        onClick={() => setSelected(item.id)}
                      >
                        查看详情
                      </button>
                    </article>
                  ))}
                </div>
              )}
              {data.total > data.pageSize && (
                <nav className="materials-pager" aria-label="材料分页">
                  <button
                    className="btn"
                    disabled={offset === 0}
                    onClick={() =>
                      setOffset(Math.max(0, offset - data.pageSize))
                    }
                  >
                    上一页
                  </button>
                  <span>
                    第 {Math.floor(offset / data.pageSize) + 1} /{" "}
                    {Math.ceil(data.total / data.pageSize)} 页 · 共 {data.total}{" "}
                    份
                  </span>
                  <button
                    className="btn"
                    disabled={offset + data.pageSize >= data.total}
                    onClick={() => setOffset(offset + data.pageSize)}
                  >
                    下一页
                  </button>
                </nav>
              )}
            </>
          )}
        </section>
        {(data || lastData.current) && (
          <AuthorityPolicy
            policy={(data || lastData.current)!.authorityPolicy}
          />
        )}
        {selected && (
          <MaterialDetail
            cache={detailCache.current}
            key={selected}
            base={base}
            id={selected}
            revision={snap.cursor + revision}
            canUpload={canUpload}
            onClose={() => setSelected("")}
            onDelivery={onDelivery}
            onReplace={(id, title) => setUpload({ id, title })}
          />
        )}
        {upload && (
          <UploadDialog
            taskId={snap.task.id}
            target={upload}
            onClose={() => setUpload(null)}
            onDone={(count, impact) => {
              setUpload(null);
              setRevision((n) => n + 1);
              setNotice(`已保存 ${count} 份材料。${impact}`);
              onRefresh();
            }}
          />
        )}
      </div>
    </div>
  );
}
function Modal({
  title,
  children,
  onClose,
}: {
  title: string;
  children: ReactNode;
  onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    const dialog = ref.current!;
    dialog.focus();
    const key = (event: KeyboardEvent) => {
      if (dialog !== [...document.querySelectorAll(".materials-modal")].at(-1))
        return;
      if (event.key === "Escape") {
        event.preventDefault();
        close.current();
      }
      if (event.key === "Tab") {
        const items = [
          ...dialog.querySelectorAll<HTMLElement>(
            "button:not(:disabled),a[href],input:not(:disabled),select,summary,textarea",
          ),
        ].filter((e) => e.getClientRects().length > 0);
        const first = items[0],
          last = items.at(-1);
        if (
          event.shiftKey &&
          (document.activeElement === first ||
            document.activeElement === dialog)
        ) {
          event.preventDefault();
          last?.focus();
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault();
          first?.focus();
        }
      }
    };
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("keydown", key);
      if (prev?.isConnected) prev.focus();
    };
  }, []);
  return (
    <div className="materials-backdrop" onClick={onClose}>
      <div
        className="materials-modal"
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <header>
          <h3>{title}</h3>
          <button className="btn" onClick={onClose}>
            关闭
          </button>
        </header>
        {children}
      </div>
    </div>
  );
}
function MaterialDetail({
  cache,
  base,
  id,
  revision,
  canUpload,
  onClose,
  onDelivery,
  onReplace,
}: {
  cache: Map<string, Detail>;
  base: string;
  id: string;
  revision: number;
  canUpload: boolean;
  onClose: () => void;
  onDelivery: (version?: string, section?: number) => void;
  onReplace: (id: string, title: string) => void;
}) {
  const [version, setVersion] = useState(""),
    [preview, setPreview] = useState(false);
  const resource = useRead<Detail>(
    `${base}/materials/${encodeURIComponent(id)}${version ? `?version=${encodeURIComponent(version)}` : ""}`,
    true,
    revision,
    cache,
  );
  const data = resource.data;
  return (
    <Modal title="材料详情" onClose={onClose}>
      {resource.error ? (
        <ErrorState retry={resource.retry} />
      ) : !data ? (
        <p role="status">正在读取材料与引用详情…</p>
      ) : (
        <div className="materials-detail">
          <h3>
            {metricDisplayName(
              data.assumption?.claim?.metric ||
                data.parameter?.claim?.metric ||
                "",
            ) || data.title}
          </h3>
          <div className="materials-row-meta">
            <span>{data.sourceLabel}</span>
            <span>提供者：{data.author}</span>
            {data.authority && <span>{data.authority} 级来源</span>}
          </div>
          <div className="materials-version-bar">
            <label>
              材料版本
              <select
                aria-label="材料版本"
                value={data.selected.id}
                onChange={(e) => {
                  setVersion(e.target.value);
                  setPreview(false);
                }}
              >
                {data.versions.map((v) => (
                  <option value={v.id} key={v.id}>
                    第 {v.version} 版
                    {data.usage.some((u) => u.id === v.id && u.adopted)
                      ? " · 交付采用"
                      : ""}
                    {v.version === data.latestVersion ? " · 最新" : ""} ·{" "}
                    {when(v.at)}
                  </option>
                ))}
              </select>
            </label>
            <span>{size(data.selected.size)}</span>
            <a className="btn" href={`${base}/artifacts/${data.selected.id}`}>
              下载本版原件
            </a>
            <button className="btn" onClick={() => setPreview((v) => !v)}>
              {preview ? "收起原件" : "预览本版原件"}
            </button>
            {canUpload && data.canReplace && (
              <button className="btn" onClick={() => onReplace(id, data.title)}>
                上传新版本
              </button>
            )}
          </div>
          {data.sourceUrl && (
            <p>
              发布来源：
              <a href={data.sourceUrl} target="_blank" rel="noreferrer">
                {data.sourceUrl}
              </a>
            </p>
          )}
          <p className="materials-scope">
            {data.read
              ? data.read.state === "COMPLETED"
                ? `本版有读取成功记录 · ${when(data.read.completed_at)}。读取成功不等于已核实全部内容。`
                : `本版最近一次读取未成功：${data.read.error || "请检查文件或补充可读取的原件。"}`
              : "本版已留存；没有单独的材料读取结果记录，不能据此判断是否已通读。"}
          </p>
          {(data.assumption || data.parameter) && (
            <section className="materials-generated">
              <h4>{data.assumption ? "情景假设与边界" : "测算参数与出处"}</h4>
              <p>
                {data.assumption?.approvedByUser ||
                data.parameter?.approvedByUser
                  ? "记录标记为用户确认，具体授权范围以原始答复为准。"
                  : "记录未标记为用户确认；材料保存和报告采用不等于用户授权。"}
              </p>
              {(data.assumption?.claim || data.parameter?.claim) && (
                <p>
                  {metricDisplayName(
                    (data.assumption?.claim || data.parameter?.claim)!.metric,
                  ) || "本次测算取值"}
                  ：{(data.assumption?.claim || data.parameter?.claim)!.value}{" "}
                  {(data.assumption?.claim || data.parameter?.claim)!.unit} ·{" "}
                  {(data.assumption?.claim || data.parameter?.claim)!.period} ·{" "}
                  {(data.assumption?.claim || data.parameter?.claim)!.scope}
                </p>
              )}
              <Markdown
                text={
                  data.assumption?.rationale || data.parameter?.rationale || ""
                }
              />
              {data.assumption?.limitations && (
                <Markdown text={data.assumption.limitations} />
              )}{" "}
              {data.parameter?.sourceQuote && (
                <blockquote>
                  <Markdown text={data.parameter.sourceQuote} />
                </blockquote>
              )}
              {data.parameter?.sourceRef && (
                <p>原始出处：{data.parameter.sourceRef}</p>
              )}
            </section>
          )}
          {preview && (
            <MaterialPreview
              key={data.selected.id}
              base={base}
              version={data.selected}
              name={data.originalName}
            />
          )}
          {data.notices.map((n, i) => (
            <p className="materials-error" key={i}>
              {n}
            </p>
          ))}
          <section>
            <h4>这一版材料的实际用途</h4>
            {data.adopted.length === 0 && (
              <p className="hint">
                没有找到可还原的交付采用记录，可在下方查看分析过程中的引用。
              </p>
            )}
            {data.adopted.map((f, i) => (
              <Disclosure
                key={`${f.deliveryId}:${i}`}
                title={
                  <span>
                    <span
                      className={`pill tone-${f.current ? "ok" : "neutral"}`}
                    >
                      {f.current ? "任务成果采用" : "历史交付采用"}
                    </span>{" "}
                    {f.sections.map((s) => s.title).join("、") ||
                      f.deliveryTitle}{" "}
                    · {f.statement.slice(0, 90)}
                    {f.statement.length > 90 ? "…" : ""}
                  </span>
                }
              >
                <Markdown text={f.statement} />
                {f.quotes.map((q) => (
                  <div className="materials-quote" key={q.id}>
                    <strong>采用的原文摘录</strong>
                    <blockquote>
                      <Markdown text={q.quote} />
                    </blockquote>
                    <small>原文位置：{locator(q.locator)}</small>
                  </div>
                ))}
                <button
                  className="link"
                  onClick={() => onDelivery(f.deliveryId, f.sections[0]?.index)}
                >
                  查看对应版本的交付与依据
                </button>
              </Disclosure>
            ))}
          </section>
          {data.analysis.length > 0 && (
            <Disclosure
              title={`分析过程中的引用 · ${data.analysis.length}${data.analysisTruncated ? "＋" : ""} 条`}
            >
              <p className="hint">
                这些是过程记录，是否进入交付以其上方的采用记录为准。
              </p>
              {data.analysis.map((f) => (
                <div className="materials-analysis" key={f.id}>
                  <span className="pill tone-neutral">
                    {(
                      {
                        CONFIRMED: "分析结论已确认",
                        REJECTED: "已被拒绝",
                        STALE: "已失效",
                      } as Record<string, string>
                    )[f.state] || "过程记录"}
                  </span>
                  <Markdown text={f.statement} />
                </div>
              ))}
            </Disclosure>
          )}
          <Disclosure title="版本留存信息">
            <p>原文件名：{data.originalName}</p>
            <p>留存时间：{when(data.selected.at)}</p>
            <p className="materials-digest">内容摘要：{data.selected.digest}</p>
            <p className="hint">仅用于核对文件一致性，不代表内容已核实。</p>
          </Disclosure>
        </div>
      )}
    </Modal>
  );
}
function locator(value: Record<string, unknown>) {
  const labels: Record<string, string> = {
    page: "页码",
    pageNumber: "页码",
    section: "章节",
    line: "行",
    startLine: "起始行",
    endLine: "结束行",
    sheet: "工作表",
    cell: "单元格",
    start: "起始位置",
    end: "结束位置",
    offset: "文字位置",
  };
  return (
    Object.entries(value || {})
      .filter(([k, v]) => labels[k] && ["string", "number"].includes(typeof v))
      .map(([k, v]) => `${labels[k]} ${v}`)
      .join(" · ") || "未记录页码或段落，请按摘录核对原件"
  );
}
function MaterialPreview({
  base,
  version,
  name,
}: {
  base: string;
  version: Version;
  name: string;
}) {
  const [content, setContent] = useState<string | null>(null),
    [error, setError] = useState(""),
    [retry, setRetry] = useState(0);
  const url = `${base}/artifacts/${version.id}?inline=1`;
  const pdf = version.mime === "application/pdf" || /\.pdf$/i.test(name),
    image = version.mime.startsWith("image/"),
    text =
      version.mime.startsWith("text/") ||
      /json|xml|csv/.test(version.mime) ||
      /\.(md|txt|csv|json)$/i.test(name),
    markdown = /markdown/.test(version.mime) || /\.md$/i.test(name);
  useEffect(() => {
    if (!text) return;
    const c = new AbortController();
    setError("");
    fetch(url, { signal: c.signal })
      .then(async (r) => {
        if (!r.ok) throw new Error();
        const reader = r.body?.getReader();
        if (!reader) return "";
        const decoder = new TextDecoder();
        let value = "",
          bytes = 0;
        while (true) {
          const { done, value: chunk } = await reader.read();
          if (done) break;
          bytes += chunk.length;
          value += decoder.decode(chunk, { stream: true });
          if (bytes >= 512 * 1024) {
            await reader.cancel();
            return value + "\n\n（预览仅显示前 512 KB，可下载完整原件。）";
          }
        }
        return value + decoder.decode();
      })
      .then((v) => {
        if (!c.signal.aborted) setContent(v);
      })
      .catch(() => {
        if (!c.signal.aborted) setError("原件读取失败");
      });
    return () => c.abort();
  }, [url, text, retry]);
  return (
    <section className="materials-preview">
      <h4>第 {version.version} 版原件</h4>
      {pdf ? (
        <iframe src={url} title={name} />
      ) : image ? (
        <img src={url} alt={name} />
      ) : !text ? (
        <p>此格式请下载原件后查看。</p>
      ) : error ? (
        <ErrorState retry={() => setRetry((n) => n + 1)} />
      ) : content === null ? (
        <p role="status">正在读取原件…</p>
      ) : markdown ? (
        <Markdown text={content} />
      ) : (
        <pre>{content}</pre>
      )}
    </section>
  );
}
function UploadDialog({
  taskId,
  target,
  onClose,
  onDone,
}: {
  taskId: string;
  target: { id?: string; title?: string };
  onClose: () => void;
  onDone: (count: number, impact: string) => void;
}) {
  const [files, setFiles] = useState<File[]>([]),
    [origin, setOrigin] = useState(""),
    [busy, setBusy] = useState(false),
    [error, setError] = useState(""),
    [completed, setCompleted] = useState(0);
  const batch = useRef(
    `material-${Date.now()}-${Math.random().toString(36).slice(2)}`,
  );
  const impact = useRef({ results: 0, findings: 0 });
  const submit = async () => {
    if (!files.length) return;
    setBusy(true);
    setError("");
    try {
      for (let i = completed; i < files.length; i++) {
        const saved = await uploadMaterial(taskId, files[i], {
          targetArtifactId: target.id,
          originUrl: origin.trim(),
          clientMaterialId: `${batch.current}:${i}`,
        });
        impact.current.results += saved.affectedResults || 0;
        impact.current.findings += saved.affectedFindings || 0;
        setCompleted(i + 1);
      }
      onDone(
        files.length,
        impact.current.results || impact.current.findings
          ? `本次更新影响 ${impact.current.results} 份成果、${impact.current.findings} 条结论，可前往执行图查看复核进度。`
          : "可在清单中核对版本与引用。",
      );
    } catch (e: any) {
      setError(e.message || "上传失败");
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal
      title={target.id ? "上传材料新版本" : "上传材料"}
      onClose={() => {
        if (!busy) onClose();
      }}
    >
      <div className="materials-upload">
        {target.id ? (
          <p>
            更新「{target.title}
            」。旧版及其引用会保留；采用旧版的相关成果可能需要重新核查。
          </p>
        ) : (
          <p>
            上传任务原件。与已有材料同名的文件会保存为新版本；不同材料请使用不同文件名。
          </p>
        )}
        <label>
          选择文件
          <input
            type="file"
            multiple={!target.id}
            disabled={busy || completed > 0}
            onChange={(e) => {
              setFiles(Array.from(e.target.files || []));
              setCompleted(0);
              setError("");
            }}
          />
        </label>
        <label>
          原始发布链接（选填）
          <input
            type="url"
            disabled={busy || completed > 0}
            value={origin}
            placeholder="https://…"
            onChange={(e) => setOrigin(e.target.value)}
          />
        </label>
        {files.length > 1 && (
          <p className="hint">
            填写的来源链接将用于这一批文件；来源不同时请分批上传。
          </p>
        )}
        {files.length > 0 && <p>{files.map((f) => f.name).join("、")}</p>}
        {error && (
          <p className="materials-error" role="alert">
            {error}
            {completed > 0
              ? ` 已保存 ${completed} 份，重试会从未完成的文件继续。`
              : ""}
          </p>
        )}
        <button
          className="btn primary"
          disabled={
            busy ||
            files.length === 0 ||
            Boolean(origin && !/^https?:\/\/\S+$/.test(origin.trim()))
          }
          onClick={() => void submit()}
        >
          {busy
            ? `正在保存 ${completed} / ${files.length}…`
            : error
              ? "重试上传"
              : target.id
                ? "保存新版本"
                : "上传并保存"}
        </button>
      </div>
    </Modal>
  );
}
function AuthorityPolicy({ policy }: { policy: Overview["authorityPolicy"] }) {
  return (
    <Disclosure title="如何理解 A / B / C 级来源">
      <p>
        等级描述来源类型，不代表原文全部核实。材料是否被采用、是否读取成功与来源等级分别记录。
      </p>
      <dl>
        <dt>A 级 · 一手来源</dt>
        <dd>
          监管、交易所及原始披露资料。本任务采用的一手来源域名（包含子域名）：
          <div className="materials-hosts">
            {policy.primaryHosts.map((h) => (
              <span key={h}>{h}</span>
            ))}
          </div>
        </dd>
        <dt>B 级 · 整理或转述来源</dt>
        <dd>机构整理、媒体转述等资料，需结合原始出处核验。</dd>
        <dt>C 级 · 线索或待核实来源</dt>
        <dd>
          用于查找原文、说明假设，不能单独证明事实已核实。线索域名：
          <div className="materials-hosts">
            {policy.nonEvidenceHosts.map((h) => (
              <span key={h}>{h}</span>
            ))}
          </div>
        </dd>
      </dl>
      <p>
        上传材料默认等级为 {policy.materialDefault}
        ，按登记来源分类；仅凭“年报”等文件名不认定为一手来源。
      </p>
      <p>需核对原始出处的文件类型：{policy.primaryDocTypes.join("、")}。</p>
    </Disclosure>
  );
}
