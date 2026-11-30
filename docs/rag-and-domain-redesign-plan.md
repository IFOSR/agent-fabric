# Agent Fabric 领域资产重构、本地 RAG 检索与可读报告交付技术方案

> 日期：2026-11-30  
> 背景：针对 `task_3b26d831bb4f`、`task_1e6e92618d62`（隆基绿能信用分析，耗时近 2 小时仍未完结）全链路复盘，并对照参考服务 Credit Agent（`http://14.103.216.193:8080/`）的执行模型与交付标准，制定的可落地技术改造方案。

---

## 0. 最高架构原则：AF 框架与领域资产严格松耦合

**任何具体行业的业务规则、指标名称、财务口径、报告版式、数据源路径、语料切分逻辑，严禁污染 AF 通用框架。**

本方案所有改动必须严格遵守以下边界红线（代码审查与 `scripts/check-architecture.py` 架构检查一票否决）：

| 层级 | 职责边界（允许做什么） | 严格禁止（绝不允许做什么） |
|---|---|---|
| **AF 通用框架层**（`rust/src/`、`rust/pi-extension/`） | • 通用的 DAG 规划、派发、审核、交付、审计与白盒溯源引擎；<br>• 通用计算与规则校验机制（完全由冻结领域包声明驱动）；<br>• 通用的 RAG 检索客户端协议（`af_rag_search` 仅传通用 `query` + 开放式 `filters: Record<string, string>` + `topK`）；<br>• 通用来源级别标记（只标不拒）、通用图表宽容渲染、通用机器 ID 清洗护栏与 `polishedMarkdown` 交付通道。 | • 禁止在 Rust 核心代码或 `af-extension.ts` 中写死任何具体行业词汇（如“光伏”“隆基”“信贷”“资产负债率”“年报”“公司代码”）；<br>• 禁止在 `af_rag_search` 工具参数或框架 schema 中写死 `company` / `stockCode` / `annual_report` 等金融专属过滤字段；<br>• 禁止把 Credit Agent 的五维评分、报告章节标题或行业指标硬编码进 `tool_deliver` / `delivery_render.rs` / `build_system_prompt`。 |
| **本地 RAG 服务层**（`services/rag/`） | • 提供**领域无关**的混合检索内核（LanceDB + BM25 + 向量 + RRF + 通用 `metadata: dict[str, str]` 过滤 + 通用 Markdown/表格/PDF/HTML/XLSX 解析与切块）；<br>• 行业语料元数据提取器以**可插拔配置/领域插件**形式（如 `corpus_profile` YAML）挂载，切换行业只需换一份语料目录与元数据提取配置。 | • 禁止在 RAG 服务 HTTP API 或 LanceDB 核心表结构里把某一个行业的业务字段写死成必填硬编码列（应采用通用字段 + 扩展 `metadata` / 可配置过滤字段）。 |
| **领域资产包层**（`packages/*`、`scenarios/*`） | • 声明本领域的模块目录（`modules`）、角色与能力归属、知识与公式规则、标准（`standards`）、报告版式与润色模板（`delivery.template` & `delivery.polishInstructions`）、以及本领域 RAG 元数据过滤键说明（如在光伏信贷包的知识/配置中声明本库支持按 `entity` / `period` / `category` 过滤）。 | • 领域资产之间不得相互冲突或向框架索要硬编码特判。 |

> **检验标准**：把 `packages/photovoltaic-credit` 替换成 `packages/food-cold-chain`（冷链验收）、`packages/public-tender`（招投标）或任何新行业包 + 对应离线语料，**AF Rust 框架代码和 RAG 检索服务内核无需改动一行即可直接运行**。

---

## 1. 现状问题与核心目标

### 1.1 实测根因复盘

在 `task_1e6e92618d62` 的 114 分钟运行记录中，`industry / subject / risk` 在前 25 分钟均已验收完成，但任务最终卡死在 `financial` 节点（679 + 139 = 818 轮模型调用、1,045 次资料读取、91 分钟中 83.9 分钟耗在 LLM 往返思考上）。核心瓶颈归结为 6 类：

| 序号 | 问题 | 实测表现 | 根本原因 |
|---|---|---|---|
| 1 | **领域资产过于琐碎且存在重复与冲突** | 全报告共 97 条必需义务，`financial` 独占 40 条（其中 11 组财务指标在 `OB-FIN-*` 与 `OB-PV-METRIC-*` 中完全重复），`risk` 拆成 31 条独立必答项；多条原件存在未定口径 | 将 Excel 规则 1:1 展开为独立验收标准，叠加通用包与光伏包未去重合并 |
| 2 | **来源分级误杀正常计算** | 全任务 64 条 `finding` 被直接 `REJECTED`（财务占 41 条），100% 死于 `K-ASSERT-EVD-INDUSTRY-A` | 规则在 `checker.rs` 中对所有 `finding` 全局生效，将 B 级来源（新浪/东财等）一刀切拒绝 |
| 3 | **信息检索逐行盲扫、无索引、依赖外网** | `af_material_read(locate)` 434 次（140 次扑空，32% 空转）、小窗切片领证 192 次、巨潮盲猜 PDF 编号 32 次 404、`af_web_fetch` 308 次 | 缺少跨文档语义+全文混合检索索引；`locate` 不签发 `evidenceId`；`read` 默认仅给首行签发 1 条 `evidenceId`；Demo 阶段仍实时抓公网 |
| 4 | **主 Agent 规划信息黑盒与依赖误配** | 开局盲猜 `moduleId` 连续失败 21 次，且把 `n_operations` 错误串行挂在 `n_financial` 下游 | System Prompt 未列出合法 `retainedModules`（`moduleId`、负责人、前置 `deps`），报错不提示合法值 |
| 5 | **图表/局部修订校验阻断业务交付** | 4 次 `REPORT_DATA_INVALID` 导致财务两次重写 14k tokens 大提交体；返工提交报错 30+ 次 | 图表展示层被做成阻断门禁，且渲染器不兼容 ECharts 标准 `[x, y]` 二元组与顶层 `data` 写法 |
| 6 | **最终报告可读性差、充斥机器变量** | 交付物中残留 `OB-*`、`find_*`、`ev_*`、`K-CALC-*`、`met/not_met` 等内部编号与审计腔 | `af_deliver` 直接硬拼接模块草稿，缺少主 Agent 面向业务读者的统一润色与去机器化渲染 |

### 1.2 改造目标

1. **领域资产经典化**：对标 Credit Agent，重建清晰、无重复、无冲突的 `photovoltaic-credit` 经典领域资产（97 条义务 → **13 条**核心模块标准），每个专业 Agent 明确固定其负责的资产与规则。
2. **检索能力 RAG 化 + 离线优先**：接入成熟开源 RAG（**LanceDB + 中文 Hybrid Search**），将本机已有 28 家光伏龙头近三年年报及官方/政策/评级/研报语料一次性离线灌库；Demo 阶段默认关闭公网实时抓取（保留配置开关随时可开），将单次取数从 4~6 轮压至 **1 轮直达**。
3. **来源只标记不拒单、图表宽容放行**：A/B/C 来源分级仅作客观标记与白盒溯源，不再触发服务端 `REJECTED`；图表渲染兼容主流格式、失败自动降级表格，绝不阻断提交。
4. **按 Query 精准路由 + 人类可读报告交付**：主 Agent 按用户 Query 仅唤醒所需专业模块；各专业 Agent 完成各自模块并入库审计后，由主 Agent 站在人类审贷官视角统一润色输出，**最终报告零内部变量与机器 ID 泄漏**，整体耗时目标从近 2 小时压至 **3~8 分钟**。

---

## 2. 总体架构设计

```
                         ┌───────────────────────────┐
                         │      用户 Query / 案件     │
                         └─────────────┬─────────────┘
                                       ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│                          主 Agent（编排 + 核验 + 润色交付）                     │
│  1. 读取冻结模块目录（moduleId / 角色 / 规则 / 前置依赖）                        │
│  2. 按 Query 意图按需裁剪：仅派发回答当前问题真正涉及的模块（不限数量，无关模块不启动）│
└───────────────┬──────────────────────┬───────────────────────┬───────────────┘
                ▼                      ▼                       ▼
     ┌──────────────────┐   ┌──────────────────┐    ┌──────────────────┐
     │ company-analyst  │   │industry-analyst  │    │financial-analyst │ ...
     │  (subject 模块)  │   │  (industry 模块) │    │ (financial 模块) │
     │ 固定绑定本模块规则│   │  固定绑定本模块规则│   │  固定绑定本模块规则│
     └────────┬─────────┘   └────────┬─────────┘    └────────┬─────────┘
              │                      │                       │
              └──────────────────────┼───────────────────────┘
                                     ▼
        ┌─────────────────────────────────────────────────────────┐
        │          AF 统一检索工具：af_rag_search / af_material_read │
        │  • 默认走本地离线 RAG（web.enabled=false，可配置随时开启）  │
        │  • 命中直接返回完整 Chunk + 章节/表头单位 + 可用 evidenceId │
        └────────────────────────────┬────────────────────────────┘
                                     ▼
        ┌─────────────────────────────────────────────────────────┐
        │       本地开源 RAG 服务（LanceDB + bge-small-zh-v1.5）    │
        │  • Hybrid Search：BM25 全文 + 中文稠密向量 + RRF 重排     │
        │  • 元数据精准过滤：company / stock_code / year / doc_type │
        │  • 离线语料库：28家光伏核心企业3年年报 + 官方/政策/评级/研报│
        └─────────────────────────────────────────────────────────┘
                                     │
                                     ▼
        ┌─────────────────────────────────────────────────────────┐
        │          AF 审计与白盒溯源层（SQLite + 宽容渲染器）        │
        │  • findings / claims / evidenceId / 来源等级(仅标记不拒单) │
        │  • 图表宽容解析（支持 [x,y]/data/series，失败自动降级表格） │
        └────────────────────────────┬────────────────────────────┘
                                     ▼
        ┌─────────────────────────────────────────────────────────┐
        │          主 Agent 最终交付（对标 Credit Agent 报告版式）   │
        │  • 校验数值全部源自已确认冻结结果，零编造                  │
        │  • 统一语言风格、去除一切 OB-*/find_*/ev_*/K-CALC-* 编号  │
        │  • 产出清晰可读的 Markdown/PDF 报告 + 独立白盒溯源视图     │
        └─────────────────────────────────────────────────────────┘
```

---

## 3. 模块一：本地开源 RAG 系统设计与离线灌库方案

### 3.1 开源技术栈选型（零造轮子）

采用 **LanceDB（开源嵌入式向量+全文混合检索引擎）+ `fastembed`（ONNX 轻量化推理 `BAAI/bge-small-zh-v1.5`）+ FastAPI 轻量本地服务**。

选择理由：
- **不依赖重型运维**：LanceDB 直接落盘至本地目录（如 `var-rust/rag/lancedb/`），无需 Docker / Elasticsearch / MySQL / Redis。
- **原生 Hybrid Search**：财务年报同时需要**精确词项匹配**（如 `601012`、`资产负债率`、`合并现金流量表`、`购建固定资产`）和**语义召回**（如查“分业务毛利率”命中“分产品营业收入及毛利率情况”），LanceDB 内置 Tantivy 全文 BM25 索引 + 向量索引 + RRF（Reciprocal Rank Fusion）重排，单次混合查询延迟 **< 50ms**。
- **元数据强过滤**：支持 SQL 风格过滤（`company = '隆基绿能' AND year = '2025' AND doc_type = 'annual_report'`），彻底避免跨公司、跨年份串数。
- **Embedding 模型轻量化**：`BAAI/bge-small-zh-v1.5`（512 维，ONNX 量化版 ~95MB），本机 Apple Silicon CPU 即可快速灌库与实时编码，离线可用，无外部 Embedding API 费用。

### 3.2 通用语料适配与光伏 Demo 离线语料配置（解耦设计）

RAG 灌库器（`services/rag/ingest.py`）本身是**领域无关的通用文档解析与切块工具**，通过外部 `corpus_profile.yaml`（存放在对应场景/领域包目录，例如 `packages/photovoltaic-credit/rag-profile.yaml`）声明语料路径、目录正则到通用 `metadata` 键的映射、专有分词词典与 `source_level` 标记规则。

本次光伏信贷 Demo 对应的 `rag-profile.yaml` 直接复用本机已有语料 `/Users/yuanjubian/program/guangda/data/`（不进入框架代码）：

| 语料目录（配置在领域 `rag-profile.yaml`） | 文件规模 | `category`（通用分类） | `source_level`（仅标记） | 映射至通用 `metadata` |
|---|---|---|---|---|
| `光伏核心28家_近三年年度报告_文本版/<实体>_<编号>/<期间>年度报告.md` | 28 家实体、83 份 Markdown（~58MB） | `annual_report` | `A` | `entity`、`entity_code`、`period` |
| `OFF官方数据/` | 9 份（官方统计与公开资料） | `official_stat` | `A` | `issuer`、`period`、`topic` |
| `POL政策原文/` | 2 份（政策法规原文） | `policy` | `A` | `issuer`、`doc_no` |
| `RAT评级报告/` | 3 份（外部评估报告） | `rating_report` | `B` | `entity`、`period` |
| `BRK券商研报/` | 9 份（研究机构报告） | `research_report` | `B` | `issuer`、`period` |
| `MED财经媒体/` | 21 份（公开媒体报道） | `media` | `B` | `issuer`、`title` |
| `光伏行业智能体_外部数据源清单与关键数据总表.xlsx` | 1 份汇总表 | `summary_table` | `B` | 按 Sheet 转为结构化 Markdown 表 |

### 3.3 通用 Markdown/表格感知切块（Chunking）规范

切块器（`services/rag/chunker.py`）完全面向通用长文档与表格，不绑定任何行业关键词：

1. **多格式清洗与归一化**：
   - `.md` 直接读取；`.html` 用 `beautifulsoup4` + `markdownify` 清洗导航栏/脚本转 Markdown；`.pdf` 用 `pypdf`/`pymupdf` 抽取带页码文本；`.xlsx` 用 `openpyxl` 按 Sheet 转 Markdown 表格。
2. **结构与表格保护切块**：
   - 按 Markdown 标题层级（`# / ## / ###`）及通用编号章节（如 `第X节`）切分，维护 `section_path`。
   - **表格完整保护**：连续 Markdown 表格行作为原子块尽量不拆行；单张表超 1,800 字拆块时，**自动将表头行与最近出现的计量单位声明行（通用正则识别，如 `单位：...` / `Unit:...`）复制到续块头部**。
   - 普通叙述段落按 `target_chars = 900`、`max_chars = 1,400`、`overlap_chars = 120` 切分。
3. **行号精确记录**：
   - 每个 chunk 记录原始归一化文件内的 `line_start`、`line_end`、`char_start`、`char_end` 与 `unit_header`，供 AF 签发可精确回溯原文的 `evidenceId`。
4. **中文 BM25 分词处理**：
   - 使用开源 **`jieba`** 分词生成 `fts_text` 列建立 Tantivy FTS 索引；行业专有词典由对应领域的 `rag-profile.yaml`（`customDictPath`）按需加载，框架与 RAG 内核不内置任何行业词表。

### 3.4 LanceDB 通用表 Schema 设计

表名：`af_corpus_chunks`（支持按 `corpus_id` 隔离多个不同领域的知识库）

| 字段 | 类型 | 说明 |
|---|---|---|
| `corpus_id` | `string` | 领域语料库标识（由场景配置指定，如 `photovoltaic-credit-demo`，支持多领域隔离） |
| `chunk_id` | `string` | `sha256(corpus_id + doc_id + char_start + char_end)[:16]`，幂等去重 |
| `doc_id` | `string` | 规范化文档唯一 ID（对应落盘原文文件路径） |
| `doc_title` | `string` | 人类可读标题 |
| `rel_path` | `string` | 原文相对路径 |
| `entity` | `string` | 通用主体名（如企业/项目/产品名，无主体时为空） |
| `entity_code` | `string` | 通用主体编号（如证券代码/合同号/项目号，可选） |
| `period` | `string` | 通用期间标签（如 `2025`、`2025-Q3`，可选） |
| `category` | `string` | 通用文档分类标签（值域由领域 `rag-profile.yaml` 定义） |
| `source_level` | `string` | `A \| B \| C`（客观来源级别，仅标记展示） |
| `section_path` | `string` | 章节路径 |
| `unit_header` | `string` | 所属表格或上下文的单位声明（无则为空） |
| `extra_meta_json` | `string` | 领域自定义扩展元数据 JSON（不污染表结构） |
| `line_start` / `line_end` | `int32` | 原文起止行号（1-indexed） |
| `char_start` / `char_end` | `int32` | 原文 Unicode 字符偏移 |
| `content` | `string` | 原文内容（保留完整数字与表格格式） |
| `fts_text` | `string` | `jieba` 分词后文本，用于 BM25 检索 |
| `vector` | `fixed_size_list<float32>[512]` | `bge-small-zh-v1.5` 编码向量 |

### 3.5 RAG 服务通用 HTTP API 契约（`services/rag/server.py`）

监听 `127.0.0.1:8910`（由 `deploy/af.config.yaml` 配置 `rag.baseUrl`），全部接口领域无关：

1. **`GET /health`**：返回已加载 `corpusId` 列表、文档数、chunk 总数、索引就绪状态。
2. **`GET /v1/docs?corpusId=...&entity=...&period=...&category=...`**：列出指定语料库的文档目录与章节大纲。
3. **`POST /v1/search`**：通用混合检索接口
   - 请求：
     ```json
     {
       "corpusId": "photovoltaic-credit-demo",
       "query": "检索问题或关键词组合",
       "filters": {
         "entity": "主体名（可选）",
         "entityCode": "主体编号（可选）",
         "period": "期间（可选）",
         "category": "文档分类（可选）"
       },
       "topK": 6,
       "mode": "hybrid"
     }
     ```
   - 响应：
     ```json
     {
       "hits": [
         {
           "chunkId": "c_8a9f12...",
           "docId": "doc_001",
           "docTitle": "文档可读标题",
           "entity": "...",
           "entityCode": "...",
           "period": "...",
           "category": "...",
           "sourceLevel": "A",
           "sectionPath": "章节路径",
           "unitHeader": "单位声明（若有）",
           "lineStart": 3401,
           "lineEnd": 3465,
           "charStart": 80510,
           "charEnd": 81920,
           "score": 0.94,
           "content": "..."
         }
       ]
     }
     ```
4. **`GET /v1/docs/{docId}/slice?corpusId=...&charStart=..&maxChars=..`**：按需回读原文相邻上下文，保障 AF 原文校验与定位闭环。

### 3.6 AF 与 RAG 对接及离线/公网模式开关

1. **配置项（`deploy/af.config.yaml` & `rust/src/config.rs`，框架层只配置端点与通用开关，具体 `corpusId` 由场景/领域包绑定）**：
   ```yaml
   rag:
     enabled: true
     baseUrl: http://127.0.0.1:8910
     defaultTopK: 6
     timeoutMs: 10000

   web:
     # Demo 阶段默认关闭公网实时抓取，所有检索走本地离线 RAG；
     # 后续需要公网实时数据时改为 true 即可恢复。
     enabled: false
   ```
   对应地，在领域场景配置中声明 `ragCorpusId`（如光伏场景指向 `photovoltaic-credit-demo`，冷链场景指向 `cold-chain-demo`），AF 服务端按任务冻结的场景自动透传 `corpusId`，实现多领域完全隔离。
2. **新增通用 AF 工具 `af_rag_search`（在 `rust/src/real.rs` & `rust/pi-extension/af-extension.ts`）**：
   - 入参完全领域无关：`query`（必填）、`filters?`（通用对象：`entity?`、`entityCode?`、`period?`、`category?`）、`topK?`（默认 6，最大 12）。
   - **关键设计（一步到位签发可用证据）**：
     - 服务端按任务冻结的 `ragCorpusId` 调用 RAG `/v1/search` 拿到 `hits` 后，自动将对应离线文档（按 `docId` 幂等缓存为本任务的 `artifact_version`，不重复拷贝大文件）与命中的 `chunk` 范围直接落盘签发 **`evidenceId`**；若该 chunk 带有 `unitHeader`，同时自动签发 **`unitHeaderEvidence`**！
     - 返回给模型的每条命中都直接自带：`evidenceId`、`unitHeaderEvidenceId`、`docTitle`、`sectionPath`、`sourceLevel`、`lineStart..lineEnd`、`content`。
     - **效果**：专业 Agent 查一次 `af_rag_search`，**1 个回合内同时拿到完整表格/段落 + 单位表头 + 可直接传入 `af_calculate` / `af_finding_commit` 的 `evidenceId`**，彻底消灭原先“list → 猜文件 → locate → read → 切片领证”的 5 回合循环。
3. **关闭公网时的工具裁剪**：
   - 当 `web.enabled == false` 时，在 `spawn_execution` 下发 `AF_ALLOWED_TOOLS` 时**自动剔除 `af.web_search` 与 `af.web_fetch`**，并注入 `af.rag_search`；避免模型徒劳尝试公网工具，也省掉这两个工具的 schema token。
4. **窗口块级 `evidenceId` 校验兼容（`rust/src/real.rs`）**：
   - 当 `claim` 引用一个 RAG chunk 级（或 `material_read` 窗口级）的 `evidenceId` 并提供 `quote` 时，服务端校验 `quote` 是该 chunk 原文中的真实连续子串（数值校验仍严格核对原文原值与单位倍率），无需模型再对同一张表的 20 行分别切片领 20 个 `evidenceId`。

---

## 4. 模块二：按 Credit Agent 经典结构重塑领域资产

彻底废弃现有 `packages/photovoltaic-credit` + `packages/credit-report` 中 97 条琐碎、重复、自相矛盾的资产，以 **Credit Agent（`web-0018`）的经典五维结构**为蓝本，重建清爽、确定、无歧义的 v2.0 领域包。

### 4.1 抛弃与清理清单

以下旧资产直接移除，不再冻结进新任务：
- 移除 `OB-PV-METRIC-01..25`（其中 11 项与 `OB-FIN-*` 完全重复，其余多为无公开年报口径或端点歧义的细项）；
- 移除 `OB-PV-EVENT-01..13` 和 `OB-K-POL-PV-*` 拆成 28 条独立必答标准的做法（合并归组为 2 条清晰标准）；
- 移除 `K-ASSERT-EVD-INDUSTRY-A` 的拒绝阻断属性；
- 移除旧包里遗留的“原件版本冲突待确认/暂不计算五维总分/不计算正式额度”等自相矛盾的裁定补丁文本（改为在领域包里直接定死一套清晰口径）。

### 4.2 新版领域资产结构（7 个经典模块，13 条清晰标准）

新建/重构版本：`packages/photovoltaic-credit-v2`（或升级 `photovoltaic-credit` 到 `2.0.0`、`credit-report` 到 `2.0.0`）：

| `moduleId` | 负责专业 Agent | 前置依赖 `deps` | 固定绑定的标准（共 13 条） | 固定绑定的核心规则 / 公式 |
|---|---|---|---|---|
| `subject` | `company-analyst` | `[]` | `STD-SUBJECT`：客户概要与股权治理（企业名称、代码、行业分类、注册资本、实控人及持股、核心业务、画像结论） | `K-ASSERT-EVD-LOCATOR` |
| `industry` | `industry-analyst` | `[]` | `STD-IND-MACRO`：行业供需/政策/竞争定性判断；<br>`STD-IND-SCORE`：行业 5 项核心指标量化扣分（全国光伏/集中式/分布式新增装机同比、太阳能发电量同比、全国弃光率，满分 25 分） | `K-CALC-PV-IND-*`（5 项同比与弃光率）<br>行业 5 项分段扣分规则 |
| `operations` | `operations-analyst` | `[]` | `STD-OPS-STRUCTURE`：近三年主营业务板块收入占比与毛利率（如硅片/电池组件/电站/其他）；<br>`STD-OPS-SUPPLY`：供应链稳定性（前五大供应商集中度、应付账款周转天数、物流履约成本占比 + 同业均值 + 集中度扣分规则，满分 10 分） | `K-CALC-SEGMENT-SHARE`、`K-CALC-SEGMENT-MARGIN`、`K-CALC-SC-SUPPLIERS`、`K-CALC-FIN-DPO`、`K-CALC-SC-LOGISTICS` |
| `financial` | `financial-analyst` | `[]` | `STD-FIN-SOLVENCY`：偿债能力（资产负债率、流动比率、利息保障倍数，近 3 年 + 同业均值）；<br>`STD-FIN-PROFIT`：盈利能力（毛利率、净利率、加权 ROE、EBITDA 利润率、净利润，近 3 年 + 同业均值）；<br>`STD-FIN-CASHFLOW`：现金流能力（经营现金流净额、自由现金流、现金流利息覆盖倍数，近 3 年 + 同业均值）；<br>`STD-FIN-RULES`：核心风控规则与扣分判定（资产负债率 ≤70% 底线、EBITDA 利润率 <10% 扣 2.5 分、利息保障倍数 ≥1.5 & 现金流底线、有效净资产 `NA`） | `K-RULE-MET-DEBT`、`K-CALC-FIN-CURRENT`、`K-CALC-FIN-INTEREST`、`K-CALC-FIN-GROSS`、`K-CALC-FIN-NET`、`K-CALC-FIN-EBITDA`、`K-CALC-FIN-EBITDA-MARGIN`、`K-CALC-FIN-FCF`、`K-CALC-FIN-CASH-INTEREST`、`K-CALC-FIN-NA`、`K-RULE-FIN-EBITDA`（<10% 扣 2.5） |
| `risk` | `risk-analyst` | `[]` | `STD-RISK-POLICY`：光伏合规准入四类清单逐项判定（支持类 / 限制类 / 风控底线 / 投向建议，明确 ✅/❌ 与依据）；<br>`STD-RISK-CREDIT`：信用行为、评级、重大诉讼/处罚、担保质押核查（满分 10 分） | 光伏合规准入清单规则 |
| `sensitivity` | `financial-analyst` | `[financial, operations]` | `STD-SENS-SCENARIOS`：5 项量化敏感性情景（产品价格下跌、成本/硅料波动、账期压缩、毛利率修复、经营现金流改善） | `K-CALC-SENS-*`（5 项情景公式） |
| `recommendation` | `credit-generalist` | `[subject, industry, operations, financial, risk, sensitivity]` | `STD-RECOMMENDATION`：五维评分汇总（行业 25 + 经营 25 + 财务 30 + 信用 10 + 供应链 10 = 100）、准入分级（≥90 优先 / 75–90 有条件 / ≤75 不通过）、授信额度测算与核心风险提示、担保及贷后管理建议 | `K-CALC-PV-LIMIT`、准入分级阈值规则 |

### 4.3 需求驱动的动态拆解与 `moduleId` 可选预设

- **不存在人为的 `full / focused` 区分**：一切任务都从**理解用户的真实需求**出发，按实际需要动态拆解子任务节点并匹配最合适的专业 Agent，绝不为了适配固定模块表而强行拉入无关模块。
- **`moduleId` 是纯可选的领域标准快捷预设**：
  - 当某个子任务恰好对口领域包中的预制模块（例如“分析某单家企业的财务健康度”对口 `financial`）时，主 Agent 可填 `moduleId` 一键复用该预设的标准与公式；
  - 当用户需求不在单企业预设范围内（例如“生成新能源行业银行信贷分析报告”、跨企业横向对比、自定义专题排查）时，主 Agent **不填 `moduleId`**，直接写明每个节点的 `scope` 与自定义 `standards`，同样可正常委派、验收并交付 `document` / `report` 或 `answer`；
  - 交付门禁改为核对**本次按需规划出的实际必交节点是否全部完成与采用**，不再强迫非单企业报告凑齐单企业 7 模块。

### 4.4 通用 RAG 检索增强（邻块补全 + 批量并发检索，不做特定 Query 特制表）

不为任何特定 Query（例如同业对比）预先编写硬编码汇总表；而是从检索内核上通用提效：
- **邻块自动补全（`expandNeighbors=true`）**：RAG 命中表格或长段落 chunk 时，自动合并同文档同章节前后相邻块（受 `maxExpandedChars=3600` 上限约束），1 次检索即可给齐完整表格与单位表头，避免模型退回 `af_material_read` 逐页裸翻；
- **单回合批量查询（`queries: [...]`，最多 6 组）**：`af_rag_search` 支持一次并行提交多组 `{query, filters, topK}`，多主体/多维度检索 1 个 LLM 回合即可拿齐带 `evidenceId` 的原文证据。

---

## 5. 模块三：框架层 4 项核心改造细节

### 5.1 来源等级“只标记、不拒单”（`rust/src/domain/checker.rs` & `rust/src/real.rs`）

1. **`rust/src/domain/checker.rs`**：
   - `eval_assert` 中 `"evidence_authority_min"` 保留评估逻辑用于记录审计信息（例如 `detail: "来源等级：B（未达到建议一手等级 A）"`），但其结果在 `RuleVerdict::blocks_calculation()` 中**返回 `false`**（降级为信息标注 / `advisory`，永不触发 `finding.state = REJECTED`）。
   - 保留 `evidence_locator`（必须有真实原文定位，不能凭空编造）作为唯一证据硬底线。
2. **`rust/src/real.rs`**：
   - `commit_finding` 在返回体与落库字段中清晰输出 `evidenceAuthorities: ["A"] / ["B"]`，供主 Agent 审核与 UI 白盒面板展示，但不因来源为 B 或 C 拒绝保存计算正确的 `finding`。
3. **单测更新**：
   - 更新 `rust/src/real.rs` 中对 `K-ASSERT-EVD-INDUSTRY-A` 的断言测试，验证其记录 `verdict`/`authority` 标注且不将正确计算判为 `REJECTED`。

### 5.2 主 Agent 规划透明化（`rust/src/real.rs` & `rust/src/task_contract.rs`）

1. **`rust/src/real.rs` (`build_system_prompt` 主 Agent 分支)**：
   - 当 `effective.build_report` 存在时，自动渲染紧凑的 `## 可用模块目录（af_plan 的 moduleId 必须从下列精确选取）`：
     ```markdown
     - `subject`｜一、客户概要与评价摘要｜角色: company-analyst｜前置: 无
     - `industry`｜二、行业风险与竞争地位｜角色: industry-analyst｜前置: 无
     - `operations`｜三、企业经营与供应链｜角色: operations-analyst｜前置: 无
     - `financial`｜四、财务健康度｜角色: financial-analyst｜前置: 无
     - `risk`｜五、信用行为与合规准入｜角色: risk-analyst｜前置: 无
     - `sensitivity`｜六、敏感性分析｜角色: financial-analyst｜前置: financial, operations
     - `recommendation`｜七、授信建议与综合评价｜角色: credit-generalist｜前置: subject, industry, operations, financial, risk, sensitivity
     ```
2. **`rust/src/task_contract.rs:152`**：
   - 当 `moduleId` 不存在时，报错信息改为：
     `模块 {id} 不在当前任务的有效构建范围内；当前可用 moduleId：{valid_list}`。
   - 彻底消灭 21 次盲猜 `moduleId` 和错误串行依赖。

### 5.3 图表宽容解析与展示层解耦（`rust/src/delivery_render.rs`）

修改 `chart_markdown` 与 `chart_data_table`，贯彻**“数据真实即放行，展示形态不阻断”**原则：

1. **输入形态全面归一化（新增 `normalize_chart_series`）**：
   - 支持 `metrics: [...]`（绑定已确认 claim）；
   - 支持 `series: [{ name/label, data: [...] }]`，其中 `data` 元素同时兼容：
     - 纯数字：`24.24`
     - 对象：`{ "x"/"label"/"name"/"period": "2023", "y"/"value": 24.24 }`
     - **二元组数组**：`["2023", 24.24]`（或 `["2023", "{{claim:...}}"]`）
     - 占位符字符串：`"{{claim:metric@2023}}"`（自动从本模块已确认 `claims` 解析数值）
   - 支持无 `series` 时的顶层简写：`data: [[x, y], ...]` 或 `points: [{ label, value }]`（自动包装成 1 条 `series`）。
2. **渲染降级与不阻断策略**：
   - 优先渲染为内嵌 SVG 折线图 / 柱状图；
   - 若因多单位混用、缺失维度或特殊结构无法画图，**自动降级为规范 Markdown 数据表**；
   - 若 `charts[i]` 仍无结构化数据但带有标题/说明（如定性流程图或注释），渲染为可读提示块并记录非阻断 `notice`，**不再抛出 `REPORT_DATA_INVALID` 打回整份模块提交**；
   - 仅当图表显式引用了**不存在的 `metric` 或存在数值冲突**时才提示数据错误。

### 5.4 局部修订降摩擦 & 提交草稿留存（`rust/src/real.rs` & `rust/src/real/scoped_work.rs`）

1. **`af_submit_result` 失败自动落盘 `submission_draft`**：校验失败时将原始提交载荷保存到草稿记录，避免失败后让模型重新生成 14,000 tokens。
2. **报错自带精确索引**：`editTargets` 下标越界或漏项时，报错直接列出当前合法的 `[(item, target, standardId, path)]` 列表。

---

## 6. 模块四：面向人类可读的报告润色与交付规范（对标 Credit Agent）

### 6.1 现状问题与根本解法

当前 AF 交付的报告之所以充满机器感，是因为 `af_deliver(form="document"|"report")` 强制机械拼接各子模块的原始 `content.body`，导致正文里混杂：
- 内部标准号与结论 ID（`OB-FIN-DEBT`、`find_3338d65d`、`ev_6b31bddb`、`K-CALC-FIN-GROSS`）；
- 内部状态词与工程术语（`met`、`not_met`、`not_evaluable`、`findingRefs`、`standardResponses`）；
- 各子 Agent 各自为政的标题层级、重复的“研究口径声明”、割裂的语气。

**核心原则：审计溯源留在白盒层，最终报告完全面向人类业务读者（银行审贷官）。**

### 6.2 交付链路改造（`rust/src/real.rs` `tool_deliver` & `rust/src/delivery_render.rs`）

1. **允许主 Agent 在 `af_deliver(form="document"|"report")` 中提交润色后的可读总稿 `polishedMarkdown`（同时强制绑定所有已验收的 `resultIds`）**：
   - **安全护栏（防编造不丢严谨）**：
     - 仍要求所有关联模块的 `resultIds` 必须全部 `ACCEPTED`；
     - 服务端对 `polishedMarkdown` 做**轻量化事实一致性校验**（主表关键数值须来自已验收模块的冻结 `claims`，或支持主 Agent 用 `{{claim:...}}` 占位符由服务端替换为格式化后的可读数值，如 `64.43%`、`-64.20亿元`、`1.29x`）；
     - 服务端自动执行**机器标识清洗检测（Sanitization Guard）**：若最终报告正文中仍出现 `find_[0-9a-f]+`、`ev_[0-9a-f]+`、`artv_[0-9a-f]+`、`OB-[A-Z0-9-]+`、`K-CALC-[A-Z0-9-]+`、`standardResponses` 等机器内部 ID，给出明确提示让主 Agent 清理，确保交付给用户的正文 100% 干净。
   - **白盒与正文分离**：
     - 用户在工作台“报告区”看到的是**干净、统一、人类可读的正式信用评价报告**；
     - 所有 `findingId`、`evidenceId`、原文行号、A/B/C 来源分级、公式计算链完整保留在工作台的“过程/白盒溯源”与交付元数据（`deliverable.provenance`）中，随时可点击核查。

### 6.3 双标准报告版式体系（由领域资产包声明，框架通用路由与渲染）

> **松耦合说明**：下述两套标准报告模板、写作规范与引用样式**全部声明在领域资产包**（`packages/photovoltaic-credit/delivery/templates/`）中，支持按模板标识（`templateId`，如 `enterprise-credit` / `industry-credit`）在领域包内声明多套标准报告版式；**AF 通用框架只负责按主 Agent 选择的 `templateId` 提供模板读取、`polishedMarkdown` 交付通道、占位符替换与机器 ID 清洗护栏，不硬编码任何具体行业章节名或信贷结构**。

用户已明确给出两份金标准参考报告，主 Agent 最终汇总润色时须按用户 Query 意图自动匹配对应模板标准：
- **标准一：企业信用评价分析报告**（对标 `/Users/yuanjubian/Downloads/隆基绿能科技股份有限公司-信用评价分析报告.pdf`，14 页）——适用于针对**具体单一企业**的信用评价/授信分析任务；
- **标准二：行业银行信贷分析报告**（对标 `/Users/yuanjubian/Downloads/新能源行业银行信贷分析报告.pdf`，40 页）——适用于针对**整个行业**的信贷研判、准入策略与客户梯队分析任务；
- **专项/局部问答**：不强制套用完整报告模板，按用户问题涉及的模块成果直接组织简明结论 + 关键数据表作答。

#### 标准模板 A：企业信用评价分析报告（`templateId: enterprise-credit`）

对标《隆基绿能科技股份有限公司信用评价分析报告》：

```markdown
# <企业全称>信用评价分析报告

本信用评估报告由结构化客户画像、维度评分、规则命中和授信策略生成。

### 维度概览

| 维度 | 评价结论 | 评分结果 |
| --- | --- | --- |
| 行业风险 | <一句话结论与扣分说明> | XX.XX/25.00 |
| 企业经营 | <一句话结论与扣分说明> | XX.XX/25.00 |
| 财务健康度 | 已量化评分 | XX.XX/30.00 |
| 信用行为 | 已量化评分 | XX.XX/10.00 |
| 供应链稳定性 | 已量化评分 | XX.XX/10.00 |

## 一、客户概要
- 企业名称（股票代码）、行业分类（含国标代码）、注册资本、实控人背景（持股与履历）、核心业务、画像结论。

## 二、风险评价
| 风险评价 | 管理建议 |
| --- | --- |
| <优先准入 / 有条件准入 / 不予准入> | <一段直击核心的综合判断：主营地位、供应链、触发的重大风险信号、综合评分与准入区间、额度/担保/监控建议> |

## 三、分项分析

### （一）行业风险
- 1. 行业结论与核心依据（增长韧性、政策导向、风险上升、结构分化）+ 行业装机趋势图
- 2. 行业风险量化准入分析（满分 25 分、得分/扣分、5 项指标逐项评分明细）

### （二）合规准入
- 总体原则
- 1. 支持类（正面清单）：逐项 ✅ / ❌
- 2. 审慎/限制类（负面清单）：逐项 ✅ / ❌
- 3. 授信风控底线（硬性要求）：逐项 ✅ / ❌
- 4. 信贷投向建议：优先 / 严控清单

### （三）企业经营
- 1. 主营业务结构及同业对比（收入占比 2025/2024/2023 三年表 + 分析结论）
- 2. 主营业务结构及同业对比（毛利率 2025/2024/2023 三年表 + 分析结论）
- 扣分原因（收入规模 / 产量产能 / 产能利用率排名等）

### （四）财务健康度
- 1、偿债能力分析（7 列表：指标 / 2025年 / 2024年 / 2023年 / 行业均值与基准 / 近三年变化描述 / 风险与健康度评价）
- 2、盈利能力分析（同上 7 列表：毛利率、净利率、ROE加权、EBITDA利润率、净利润）
- 3、现金流能力分析（同上 7 列表：经营性现金流净额、自由现金流、现金流利息覆盖倍数）
- 扣分原因（重大风险信号、盈利下滑、利润口径利息覆盖不足、触发规则明细）

### （五）信用行为
- 维度结论、评分情况（X/10）、治理/信用规则命中、评级与涉诉担保核查

### （六）供应链稳定性
- 7 列表（前五大供应商集中度、应付账款周转天数、物流成本占比）+ 扣分/未扣分说明

## 四、风险提示与授信建议
- 1. 核心授信判断（策略定位 + 综合评分 + 基础测算授信金额 + 准入依据与审批前提 + 策略偏好）
- 2. 主要风险点（逐条列示：风险标题、风险说明、支撑依据）
- 3. 授信额度、期限与担保缓释方案
- 4. 审批前置条件
- 5. 贷后监控重点（4 列表：频率[月度/季度/持续事件触发/定期重估] / 监控重点 / 监控依据 / 管理动作）

## 五、敏感性分析
- 压力测试：负面情景模拟（情景触发条件、直接影响、量化结果、授信影响）
- 正面/修复情景模拟（库存去化与现金流修复等，结构同上）
```

#### 标准模板 B：行业银行信贷分析报告（`templateId: industry-credit`）

对标《新能源行业银行信贷分析报告》（40 页，采用 `【事实】/【分析】` 清晰分层 + `[1][2]` 编号引文 + 结尾规范《参考文献》表，**正文零机器 ID**）：

```markdown
# <行业名称>银行信贷分析报告

### 核心结论摘要（审批速览）

| 维度 | 核心判断 | 审批含义 |
| --- | --- | --- |
| 行业评级 | <绿/黄/橙/红 + 信用周期阶段判断>[n] | <新增总量与存量重检策略> |
| 生命周期与需求 | <渗透率、装机/需求拐点与预测>[n] | <现金流与基数测算约束> |
| 产能过剩 | <各环节产能 vs 需求、开工率>[n] | <固贷/技改贷款审批约束> |
| 盈利与现金流 | <价格 vs 成本线、头部亏损实绩>[n] | <第一还款来源与流动性依据转向> |
| 政策 | <核心政策文号、分界时点与出清催化>[n] | <收益压制与政策事件响应机制> |
| 技术路线 | <各路线占比、成本项与旧产线风险>[n] | <抵押率折价与技改分阶段提款> |
| 海外风险 | <贸易壁垒/关税/反规避/新兴市场对冲>[n] | <海外应收账期与单一市场限额> |
| 信用风险 | <债券集中到期、尾部风险事件、头部评级>[n] | <兑付/担保链防范与尾部退出> |

**一句话判断**：<高度凝练的行业评级、总量管控、差异化结构性支持方向与核心预警变量>

## 一、行业宏观分析
- 1.1 行业定义与边界（明确产业链覆盖范围与样本基础）
- 1.2 市场规模与增长（`【事实】` + 趋势图 + `【分析】`）
- 1.3 生命周期位置
- 1.4 政策环境（关键政策梳理与传导）
- 1.5 审批要点提示（现金流、IRR 与还款来源）

## 二、产业链分析
- 2.1 产业链结构与价值分布
- 2.2 供给与产能（各环节产能/需求/过剩率/开工率对照表）
- 2.3 价格与利润池迁移
- 2.4 产业链瓶颈与授信关注

## 三、竞争格局分析
- 3.1 集中度与头部企业
- 3.2 龙头企业财务与信用概览（基于离线年报样本的头部企业横向财务对比表）
- 3.3 差异化竞争与客户梯队划分

## 四、风险识别与预警
- 4.1 周期风险与产能过剩出清风险
- 4.2 价格与盈利风险
- 4.3 政策风险
- 4.4 贸易与出海风险
- 4.5 信用传导与融资链风险
- 4.6 技术迭代风险
- 4.7 应收账款与账期风险

## 五、趋势研判
- 5.1 技术路线趋势
- 5.2 市场趋势研判
- 5.3 三情景推演（基准 / 悲观 / 乐观情景对比表）

## 六、信贷审批建议
- 6.1 行业总体评级与授信总量策略
- 6.2 细分行业准入评级（分环节准入等级表）
- 6.3 A/B/C/D 客户标准（量化分级表）
- 6.4 授信结构与关键风控条款
- 6.5 新增/存量/期限/定价指引
- 6.6 贷后监控与预警体系（绿/黄/橙/红四级预警触发条件与处置动作表 + 阈值取值逻辑说明）

## 参考文献
| 序号 | 来源文档 | 关键内容与取数位置 |
| --- | --- | --- |
| [1] | <可读文档标题与来源级别（A/B/C）> | <引用的核心数据与原文位置> |
```

> **引用规范亮点（两套模板共同遵守）**：
> - 正文中完全禁止出现 `find_*`、`ev_*`、`artv_*`、`OB-*`、`K-CALC-*`、`met/not_met` 等任何框架内部标识符；
> - 行业报告与企业报告如需展示溯源，采用人类熟悉的 `[1][2]` 角标 + 文末《参考文献》表（仅列出可读文档标题、来源级别与关键取数位置），完整机器溯源链路留存至白盒面板。

---

## 7. 工程目录与分阶段实施计划

### 7.1 涉及文件与新增目录

| 区域 | 文件 / 目录 | 改动说明 |
|---|---|---|
| **本地 RAG 服务** | `services/rag/pyproject.toml` | `lancedb`、`fastembed`、`jieba`、`fastapi`、`uvicorn`、`beautifulsoup4`、`markdownify`、`openpyxl`、`pypdf` |
| | `services/rag/ingest.py` | 离线语料扫描、Markdown/表格感知切块、单位表头继承、`jieba` 分词、同业财务指标汇总表生成、写入 LanceDB |
| | `services/rag/server.py` | FastAPI HTTP 服务（`/health`、`/v1/docs`、`/v1/search`、`/v1/docs/{docId}/slice`） |
| | `scripts/start-rag.sh` / `scripts/ingest-pv-rag.sh` | 一键离线灌库与启停脚本 |
| **AF 配置与检索对接** | `deploy/af.config.yaml`、`rust/src/config.rs` | 新增 `rag.*` 配置与 `web.enabled` 开关（Demo 默认 `false`） |
| | `rust/src/rag.rs`（新增） | Rust HTTP 客户端，调用本地 RAG，自动幂等入库 `artifact_versions` 并签发块级 `evidenceId` + `unitHeaderEvidence` |
| | `rust/src/real.rs` | 注册 `af.rag_search` 工具；`web.enabled=false` 时自动隐藏公网工具；窗口块级 `quote` 校验与行号反推 |
| | `rust/pi-extension/af-extension.ts` & `.cjs` | 注册精简的 `af_rag_search` 工具并重新打包 |
| **领域资产重构** | `packages/photovoltaic-credit/`（v2.0）<br>`packages/credit-report/`（v2.0） | 精简重构为 7 模块 / 13 标准经典结构，去除 11 组重复指标、28 条零碎拆分与冲突裁定补丁 |
| **框架 4 项收口** | `rust/src/domain/checker.rs` | `evidence_authority_min` 只标记不阻断 |
| | `rust/src/real.rs`、`rust/src/task_contract.rs` | 主 Agent 注入 `retainedModules` 目录；`af_plan` 报错附合法 `moduleId`；提交失败自动保留 `submission_draft` |
| | `rust/src/delivery_render.rs` | 图表宽容解析（支持 `[x,y]`/顶层 `data`/`points`/`series`/`{{claim:...}}`），渲染失败降级表格、不阻断提交 |
| | `rust/src/real.rs` (`tool_deliver`) | 支持主 Agent 提交润色可读总稿 `polishedMarkdown`，自动执行机器变量/ID 清洗检测与数值核对 |

### 7.2 分阶段实施与验收标准

#### Phase 1：本地开源 RAG 搭建与离线灌库（预计耗时最短、立即可测）
1. 创建 `services/rag/` 并通过 `uv` 安装依赖、下载 `BAAI/bge-small-zh-v1.5`；
2. 运行 `ingest.py` 一次性将 `/Users/yuanjubian/program/guangda/data/` 全量语料（28 家公司 3 年年报 + 官方/政策/评级/研报）灌入 `var-rust/rag/lancedb/`；
3. 启动 `rag-service`（`127.0.0.1:8910`），用 10 条典型查询做检索精度与延迟验收：
   - 隆基 2025 合并资产负债表/利润表/现金流量表 → Top-3 命中率 100%，延迟 < 100ms；
   - 隆基 2025 分产品收入与毛利率、前五大供应商、实控人持股 → Top-3 命中率 100%；
   - 国家能源局 2025 光伏新增装机与弃光率、发改委 136 号文 → Top-3 命中率 100%；
   - 晶澳/通威/天合 2025 关键财务指标 → Top-3 命中率 100%。

#### Phase 2：AF 框架对接 RAG + 4 项基础修复
1. 实现 `rust/src/rag.rs` 与 `af_rag_search` 工具，接入 `web.enabled: false` 离线开关与块级 `evidenceId` 校验；
2. 落地来源分级只标记不拒单、主 Agent `retainedModules` 目录暴露、图表宽容渲染、失败草稿落盘；
3. 全量运行 `cargo test` 确保现有 588+ 单测及新增单测全部通过。

#### Phase 3：按 Credit Agent 经典结构重构光伏领域资产 + 主 Agent 可读报告润色交付
1. 重构 `packages/photovoltaic-credit` 与 `packages/credit-report`（7 模块 / 13 标准 / 无重复无冲突）并重建生效场景版本；
2. 落地 `af_deliver` 润色交付通道与机器 ID 清洗护栏，更新主 Agent 报告润色模板（对标 Credit Agent 报告结构）；
3. 端到端实测验证：
   - **用例 A（企业信用全报告 — 对标模板 A）**：“从银行信贷视角分析隆基绿能，生成信用分析报告”
     - 验收标准：总耗时 **≤ 10 分钟**；0 次外网请求；0 次因来源级别导致的 `REJECTED`；0 次 `af_plan` 盲猜 `moduleId`；0 次图表报错阻断；5 个独立取证模块真正并行；最终报告结构与可读性对标《隆基绿能科技股份有限公司-信用评价分析报告.pdf》、正文中 **0 个** `OB-*`/`find_*`/`ev_*`/`K-CALC-*` 机器编号泄漏。
   - **用例 B（行业银行信贷分析报告 — 对标模板 B）**：“生成新能源（光伏）行业银行信贷分析报告”
     - 验收标准：主 Agent 按需选用 `industry-credit` 标准模板并并行调度行业/产业链/竞争格局（28 家样本横向对比）/风险/审批建议相关专业节点；最终报告含《核心结论摘要（审批速览）》、一至六章完整分析、`【事实】/【分析】` 分层、绿/黄/橙/红四级预警与文末 `[1][2]`《参考文献》表，对标《新能源行业银行信贷分析报告.pdf》。
   - **用例 C（局部 Query 按需裁剪）**：“隆基绿能 2025 年偿债压力和现金流怎么样？”
     - 验收标准：主 Agent 按需仅派发与该问题相关的 `financial` 模块（不触发无关模块），**≤ 2 分钟**给出带表和清晰结论的直达答复。
   - **用例 D（换任意企业验证非硬编码）**：“分析阳光电源 2025 年财务健康度并给出信用评价”
     - 验收标准：同样直接从本地离线 RAG 召回阳光电源年报数据并顺利出报告（弥补 Credit Agent 只能跑预置隆基的短板）。
