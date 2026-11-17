# AF Rust Rewrite

This directory contains the AF (Agent Fabric) server. It keeps the
**same REST / SSE contract** as the historical TypeScript server and serves the
React workbench (`apps/workbench/dist`), so the existing UI runs unchanged.

The TypeScript server implementation has been deleted: this is the only backend.
The Rust service covers HTTP/SSE, auth, persistence, materials, reports, settings,
audit, the real Pi runtime and the deterministic engine.

## Quick start (real Pi execution)

Real mode is the default: the server spawns one `pi --mode rpc` process per AF
execution and the AF extension turns every AF capability into an `af_*` tool.
The model profile defaults to **deepseek/deepseek-flash**; choose a provider and
models in **Settings → 服务与模型** (or override with `AF_MODEL_PROVIDER` /
`AF_MODEL_NAME`). AF writes the selected providers to its own
`<data-dir>/pi-agent/models.json`; it does not read or modify the native Pi model
configuration.

```bash
# 1) build the Pi extension once (or after editing rust/pi-extension/af-extension.ts)
pnpm --filter @af/pi-extension build

# 2) build and run
cd rust
cargo build
./target/debug/af-server --data-dir ../var-rust --port 8901
# open http://127.0.0.1:8901
# first visit: create a local account (register), then use Settings → 服务与模型
```

Requirements for real mode:

- `pi` 1.5+ on `PATH` (override with `AF_PI_COMMAND`);
- a provider/model configured in AF Settings with usable credentials (AF owns its
  Pi model directory; native Pi settings are not required);
- the bundled extension at `rust/pi-extension/af-extension.cjs`
  (override with `AF_PI_EXTENSION`).

The deterministic actor engine is still available for offline/contract tests:

```bash
AF_PI_MODE=simulated ./target/debug/af-server --data-dir /tmp/af --port 8911
```

Optional flags:

```bash
af-server --config ../deploy/af.config.yaml
af-server --data-dir /tmp/af --port 8911
af-server --validate              # validate scenario YAML and exit
```

Environment overrides:

`AF_CONFIG`, `AF_DATA_DIR`, `AF_SCENARIO_DIR`, `AF_HTTP_HOST`, `AF_HTTP_PORT`,
`AF_PI_MODE`, `AF_PI_COMMAND`, `AF_PI_EXTENSION`, `AF_MODEL_PROVIDER`,
`AF_MODEL_NAME`, `AF_SESSION_SECRET`, `AF_CHROME`.

## Model truncation and context budget

See `docs/model-truncation-recovery-design.md` for the design and validation
record. Operational notes:

- AF derives Pi's `compaction.reserveTokens` from the profile (window, maxTokens,
  4k/15% safety margin) and writes `<data-dir>/pi-agent/settings.json`. Do not hand
  edit `~/.pi/agent/settings.json` and do not inflate `contextWindow`.
- The extension reports every request budget to
  `/internal/observations/request` and supplies compaction summaries from the
  durable checkpoint (`session_before_compact` → `/internal/compaction/summary`).
  A compaction therefore does not depend on the model summarizing a full window.
- Truncations are classified as `request_budget_squeezed`,
  `output_budget_exhausted` or `provider_truncated`; recovery escalates
  continue → compact → rebuild-from-checkpoint and stops with
  `recovery.blocked` after `recovery.maxStalledAttempts` attempts without new
  evidence. All thresholds live in the `recovery` block of `deploy/af.config.yaml`.
- After a restart, executions left in `RUNNING` are reconciled to `IDLE` and
  rebuilt from their checkpoint (`execution.runtime_lost`).

Live recovery observation against a running server and a real task:

```bash
AF_BASE_URL=http://127.0.0.1:8901 AF_TASK_ID=task_xxx AF_E2E_WAIT=60 \
  node rust/e2e/truncation_recovery_browser_check.mjs
```

## What is implemented

| Area | Rust module | Notes |
|---|---|---|
| HTTP/SSE API | `src/api.rs` | sessions, meta, settings, tasks, messages, requests, events, artifacts, lineage, audit, exports, archives, health |
| Auth & access | `src/auth.rs` | signed session cookie, per-task permission grants |
| Config | `src/config.rs` | YAML + env overrides, users, policies, models, scenario path |
| Scenario snapshots | `src/scenario.rs` | YAML validation, content digest, per-task immutable snapshot |
| Persistence | `src/db.rs` | SQLite WAL, append-only audit triggers, idempotency keys |
| Materials & evidence | `src/materials.rs` | SHA-256 blob store, versioned materials, line/table locators |
| Report rendering | `src/report.rs` | scenario template headings, evidence appendix, gap sections |
| Settings | `src/settings.rs` | providers, model profiles, agents, tool/skill configuration |
| Real Pi runtime | `src/real.rs` | spawn `pi --mode rpc`, JSON record handling, execution tokens, internal tool API, child lifecycle, rework, stop/recover |
| Orchestration (simulated) | `src/simulation.rs` | deterministic plan DAG, delegation, checkpoint gate, result review, report review, approval/archive, stop/recover, follow-up requirement changes |
| Snapshots | `src/snapshot.rs` | API-compatible task snapshot + user-facing execution stages |
| Audit | `src/audit.rs` | query, lineage, archives, verifiable export package |

### Execution engine

Two engines share the same API, database and control plane:

- **`real` (default)** — `src/real.rs` spawns a local `pi --mode rpc` process for the
  main agent and every child execution. `rust/pi-extension/af-extension.ts` (built to
  `.cjs`) registers all AF capabilities as `af_*` tools and calls the loopback
  `/internal/tools/{name}` API with a short-lived HMAC execution token. Policy,
  approval, evidence, audit and report state therefore still live in AF, not in the
  model. The adapter handles `agent_start/agent_settled`, assistant `message_end`,
  model errors, child exit/recovery, `af_ask_user` blocking, result submission and
  review, report versions, requirement changes/rework, and process stop.
  When the main agent judges a user message to be a requirement change it calls
  `af_apply_requirement`; the server creates a **new plan version**: affected nodes and
  all transitive downstream nodes are reset to `PENDING`, old executions become `REWORK`,
  old results/findings become `STALE`, and the task stays `ACTIVE` until every
  professional part in the new plan is accepted. `af_plan_update` refuses to mark a
  node DONE before its execution is accepted and all dependencies are DONE;
  `af_report_render` refuses to create a final report while any professional part is
  still running/unaccepted, so an upstream "waiting for review" node can never have a
  completed downstream report node.

  Assistant text is streamed over SSE as `message.delta` (Pi `message_update` →
  `text_delta`); PDF materials are text-extracted with `pdf-extract` (scanned PDFs fail
  with an explicit OCR message). User messages default to the main Agent: idle prompts
  start a turn, running prompts use Pi's native `steer` queue (delivered after the
  current tool batch). `@` is the only routing exception; the UI autocompletes Agent
  names and AF sends the message to that child Pi process. Semantic decisions stay with
  the main Agent: progress uses `af_progress_snapshot`, child constraints use
  `af_update_assignment`, and requirement changes use `af_apply_requirement` (server
  validates the DAG). There is no keyword router or second server-side queue.
  Chat messages are rendered as React Markdown (headings, tables, lists, code, links),
  including the live streaming bubble; each Agent role has its own accent color and
  left border so multi-agent conversations stay scannable. Result acceptance/rework
  decisions are also appended to the chat as main-Agent review records. Report downloads
  can be requested as Markdown or PDF; PDF export uses the configured Chrome/Chromium
  executable (`AF_CHROME`, otherwise auto-detected).
- **`simulated`** — the deterministic actor engine used by the E2E suite
  (`AF_PI_MODE=simulated`). It exercises the same transitions without credentials,
  network or spawning Pi, so contract tests are fast and reproducible.

Real public web research is implemented in both modes: `af_web_search` calls the DeepSeek
Search API (`POST /v1/tools/search`) and falls back to Sogou → 360 → Bing HTML scraping
when the DeepSeek provider is not registered or the API fails
(`web.searchProvider: auto|deepseek|scrape`, `web.scrapeFallback`). Credentials are reused
from the provider AF already registered for the task's model profile (`settings.providers`,
the same `apiKey`/`baseUrl` written into the Pi `models.json`); `DEEPSEEK_API_KEY` or
`web.deepseekApiKey` only override it for a separate account. DeepSeek results
carry `rerankScore`, `authority`, `date`, `siteName` and a long `summary`; scraped results
only have title/URL/snippet and the tool response then reports `engine: "sogou"|"360"|"bing"`
plus `degraded`/`fallbacks`. `af_web_fetch` prefers the DeepSeek Fetch API
(`POST /v1/tools/fetch`, Markdown extracted server-side) and falls back to AF's own
charset-aware scraper (`web.fetchProvider`), which remains the only path for PDFs
(`pdf-extract`) and the only one subject to AF's own byte budget. Both paths keep SSRF
checks before any request, timeouts, size limits, and store the page as an artifact with
URL/quote evidence.
If a page blocks automated fetching, the audited search snippet is used and explicitly
labelled “未抓取正文，不能替代原文核验”. `web::fetch` is charset-aware (UTF-8 /
GB18030 / Big5); historical source names with broken encoding fall back to a clean
URL host. No external URL or statistic is fabricated.

Real mode was validated end-to-end with `deepseek/deepseek-flash`: 4 specialist agents,
68 evidence-backed findings, 263 source artifacts, and a 155 KB report v5 after a
requirement change. The rework bumped requirement v4→v5, plan v2→v3, added new
generation=3/4 child executions, and added the requested EU anti-subsidy section plus a
three-tier credit conclusion. See `TEST_REPORT.md` §10.

The scenario scope checkpoint is **not** created when the task is empty. It is created
from the user's first requirement message, so a generic task such as “分析新能源行业”
does not inherit the demo scenario's CATL target. If no material has been uploaded, the
main agent stops and asks for evidence instead of rendering an empty outline as a
“report v1”; uploading a material resumes the same task automatically. Findings without
a material locator stay `SUGGESTED` and are excluded from the rendered report; the gap
is listed in the “待补充事项” section instead of being asserted as fact.

When the user changes the requirement after a report exists, the engine starts a real
rework round: the requirement version increments, the current plan is replaced by a new
plan version, previous child executions become `REWORKED`, old findings/results become
stale, new child executions run with `generation=2`, and a new report version is
rendered for review. The execution graph therefore does not stay frozen at “已完成”.

## Run the E2E suite

```bash
cd rust/e2e
npm install                 # playwright-core; uses the cached Chrome for Testing
./run_all.sh
```

`run_all.sh` starts two isolated **simulated** servers (the default research scenario
and the legacy `bank-credit` governance scenario), runs:

1. `browser_test.mjs` — real Chromium, user-perspective journey, including a
   post-report requirement change and rework (16 checks)
2. `api_test.sh` — API/SSE/idempotency/rework/stop/access checks (33 checks)
3. `no_material_test.sh` — no-material task must ask for evidence, not render a report (4 checks)
4. `web_research_test.sh` — public web search when uploads are refused (3 checks)
5. `legacy_scenario_test.sh` — revenue conflict, follow-up, approval/archive,
   rejection path (17 checks)
6. a server restart and persistence verification (1 check)

Results, logs and screenshots are written to `e2e/logs/` and `e2e/screenshots/`.
See [`TEST_REPORT.md`](./TEST_REPORT.md) for the latest run.

Individual scripts:

```bash
AF_BASE_URL=http://127.0.0.1:8921 node e2e/browser_test.mjs
AF_BASE_URL=http://127.0.0.1:8921 ./e2e/api_test.sh
AF_BASE_URL=http://127.0.0.1:8922 ./e2e/legacy_scenario_test.sh
```

## Storage layout

```text
<data-dir>/
  db/af.sqlite                 SQLite (WAL)
  blobs/sha256/xx/<digest>     content-addressed immutable files
  tasks/<taskId>/
    snapshots/<scn_id>/        immutable scenario copy
    exports/<exp_id>/          audit export package
    sessions/                  logical agent sessions
```

## Operational notes

- All core modules live in one Rust binary; the internal tool API is served on the
  same port under `/internal/*` and only reachable from local Pi child processes.
- Real mode launches local Pi processes; the historical "Docker worker" runtime of the
  TypeScript server is not ported (set `AF_PI_MODE=simulated` for the deterministic
  engine).
- Settings are persisted in `app_settings`. Provider credentials entered in AF are
  stored server-side and written only to AF's own `<data-dir>/pi-agent/models.json`;
  they are not exposed to the browser and do not touch the native Pi config.
- Local auth uses a `local_users` table (`/api/session/register` and
  `/api/session/login`); every local account gets full task/settings permissions, but
  task access is still isolated per account. The first local account adopts tasks that
  predate local registration.
- The materials tab groups **用户上传 / Agent 中间产物 / 最终交付** and supports inline
  preview (Markdown/HTML/text/PDF/images); task deletion is permanent (`DELETE
  /api/tasks/{id}`) and removes the task directory, rows, reports, chat and audit.
- Settings merges provider connection and model selection into one flow: enter base
  URL/API key/API type, fetch `/models`, check the models to enable, and save. Existing
  providers can be edited in place (name, base URL, API type, key; leave key blank to
  keep it), and model profiles can be edited (model ID / token budget) without deleting
  and recreating them. The model ID field is a combobox: type any model ID manually, or
  open the arrow to pick from models already added or discovered from the provider
  (existing models are marked “已添加”). Provider and model credentials are separate from native Pi config.
- The frontend is served from the Vite build; rebuild it with
  `pnpm --filter @af/workbench build` if you change the UI.
- Data-directory backup / restore drill: `cargo run --bin af-backup -- backup|verify`
  (see `deploy/README.md` §6).

## Safety properties retained

- Task access is resolved from `task_access`; an outsider receives `403` even with a
  valid session.
- Audit events are append-only (SQLite triggers reject update/delete).
- Controlled archive actions are idempotent and bound to the approved report version.
- Stopped tasks cancel pending cards and reject new messages.
- Idempotency keys prevent duplicate task creation and duplicate approvals.
- Report confirmation is version-bound and rejects superseded reports.
