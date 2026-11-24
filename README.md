# Agent Fabric

**面向企业业务深度定制的 Agent 工作平台，让任务执行可治理、业务决定可审计、处理进展可观察、结果依据可回溯。**

Agent Fabric（AF）把业务知识、计算规则、岗位分工、验收标准和交付模板组织为有版本的**业务场景**。主 Agent 按任务目标安排专业 Agent 协作，平台负责约束权限、校验依据、保存版本、记录决定，并将成果交给用户复核。

它适用于需要明确业务口径、专业分工和证据留存的研究、调查与审查工作。仓库包含信贷研究、工程验收、食品冷链、投标等场景与领域包示例；具体任务能否运行，以场景校验和模型连接检查为准。

[部署安装](#部署安装) · [逻辑架构](#逻辑架构) · [业务定制](#如何定制企业业务) · [开发与验证](#开发与验证)

## 为什么选择 AF

### 可治理：把业务规则落实到执行过程

- **场景先校验、再保存。** 在构建专业 Agent 和领域知识时提示冲突、口径不一致及必需内容缺失；保存新版本前再次校验。用户可以选择正确口径或补充内容，再提交检测。
- **任务绑定场景版本。** 新任务采用选定版本的角色、知识、规则与交付要求；后续修改不直接改写旧任务的业务依据。历史版本保留，便于复核和按已保存版本创建新任务；运行前仍须通过适用检查。
- **职责与工具权限明确。** 主 Agent 负责规划、协调和验收；专业工作交给对应角色或兜底专业角色，避免主 Agent 自做自验。工具调用受服务端权限和本次委派约束。
- **验收决定交付。** 专业成果按冻结的任务标准逐项验收。真实业务问题退回责任角色修订；不影响内容含义的排版、标题和图表展示差异，不应造成整份报告无限返工。
- **人工介入有明确范围。** 范围确认、冲突选择、补充资料、受控操作授权和报告复核分别记录。普通查阅提示不要求用户逐条确认。

### 可审计：解释谁在何时作出了什么决定

- 持续记录成果提交、逐项验收、退回理由、用户答复、授权、要求变更和最终确认。
- 审计默认呈现中文业务说明；需要追查时，再展开完整意见、前后处置和原始记录。
- Agent 按角色筛选，覆盖该角色的各轮执行；同一成果的修订和后续验收按明确版本关系关联。
- 可以查看当前任务，也可以还原到某版交付生成的时点，避免把后来处理的结果混入过去。
- 支持导出完整任务审计包，包括场景版本、材料、证据、成果、验收和交付记录，并报告文件缺失或摘要不一致。

### 可观察：让用户看懂进展、阻碍与下一步

- **执行图**展示工作步骤、责任 Agent、依赖关系、当前状态和影响交付的问题。
- 点击节点，查看这一步做什么、目前完成什么、正在处理什么、为什么受阻，以及已有成果。
- 对话、执行图、交付与依据、审计、材料各有侧重；技术记录按需展开。
- SSE 推送消息与任务变化。重建执行、待验收、需要用户补充等状态可见，失败不会被当作完成。
- Tab 使用独立数据视图、分页、按需详情和有界缓存，避免每次切换加载整笔任务历史。报告确认成功后直接更新状态，详细内容在后台刷新。

### 可回溯：从交付结论找到当时采用的原件与规则

```text
报告版本 → 章节 → 已验收成果 → 业务结论 / 计算规则
                         └→ 证据原文 → 材料版本 → 来源与定位
```

- 材料、成果、报告与业务场景分别保留版本；新增版本不会覆盖历史引用。
- 查看报告时，可以核对每章采用的成果、规则内容、证据原文、来源等级与使用条件。
- 材料页区分用户上传、公开资料和 Agent 工作文件，展示当前交付采用的版本，并支持历史原件预览、下载。
- 计算采用明确的主体、期间、口径、公式和单位；缺数、来源不足和结论适用条件如实列出。
- 报告确认绑定具体版本，检查采用成果、依赖版本、证据和正文摘要，拒绝确认已失效或被替换的报告。

> 审计留痕与摘要校验帮助复核过程和依据，并不替代业务审批、法律合规判断或人的专业复核。当前形态为单实例部署；外部身份平台、高可用、多租户和独立执行沙箱需结合企业环境另行建设。

## 如何定制企业业务

在「设置 → 业务场景」中管理业务定义，通过领域知识、规则、专业 Agent 和交付要求形成垂直业务能力。

| 定制内容 | 解决的问题 |
| --- | --- |
| 业务目标、范围与交付形式 | 明确这类任务要完成什么，哪些事项不在范围内 |
| 专业 Agent、职责、工具、模型与 Skills | 明确谁擅长什么、何时调用、允许做什么 |
| 领域知识、来源与 A / B / C 分级 | 区分原始依据、参考资料、假设及其可支持的结论 |
| 指标、公式、阈值与适用条件 | 将业务计算口径落实为可检查的规则 |
| 模块、章节与逐项验收要求 | 将业务目标落到可验收的专业成果 |
| 历史版本与差异 | 解释相对上一版改了什么，以及旧任务为什么得出不同结果 |

AF 的通用机制与领域适配代码分别维护：专业决策、冲突解释和展示可在 `verticals/` 中定制，通过统一接口接入。默认构建保留现有信贷行为；内部团队可为新客户装配独立适配器和资产。详见[领域适配边界与构建交付](./docs/domain-adapter-architecture.md)。

领域包位于 [`packages/`](./packages/)，场景示例位于 [`scenarios/`](./scenarios/)。开发者可以通过目录导入知识、规则、提示词、Skills 和模板；业务人员可以在工作台中调整并提交校验。**仅改提示词不足以完成业务定制**：来源、口径、工具权限、验收标准和交付内容需要共同确定。

已有示例用于展示建模方式，不代表银行政策或企业制度已获确认。存在冲突或未确认的业务口径，应在场景中完成修订并通过校验后再保存用于新任务。

## 逻辑架构

```mermaid
flowchart TB
    U["业务用户 / 复核人员 / 场景维护者"]
    UI["统一工作台<br/>对话 · 执行图 · 交付与依据 · 审计 · 材料"]
    U --> UI

    subgraph AF["Agent Fabric · Rust 服务"]
        API["统一入口<br/>REST / SSE · 登录与任务权限"]
        DESIGN["业务场景管理<br/>知识 · 规则 · Agent · 验收标准 · 模板<br/>冲突校验 · 版本保存 · 任务绑定"]
        CONTROL["执行与治理<br/>任务 DAG · 委派绑定 · 权限检查<br/>版本与依赖检查 · 成果验收 · 恢复与停止"]
        EVIDENCE["依据与交付<br/>材料版本 · 来源与证据 · 规则计算<br/>模块组装 · 报告复核 · 审计导出"]
        API --> DESIGN
        API --> CONTROL
        API --> EVIDENCE
        DESIGN -->|冻结业务场景| CONTROL
        CONTROL --> EVIDENCE
    end

    UI <-->|同一服务端口| API
    CONTROL <-->|受控工具调用 / JSONL RPC| AGENTS["Pi 执行进程<br/>主 Agent：规划、协调、验收<br/>专业 Agent：调查、分析、提交"]
    AGENTS <--> MODELS["模型服务<br/>Provider / 模型配置"]
    EVIDENCE <--> SOURCES["业务资料 / 公开来源 / 已接入业务工具"]
    CONTROL --> DB["SQLite WAL<br/>任务 · 版本关系 · 权限 · 追加式审计"]
    DESIGN --> DB
    EVIDENCE --> DB
    EVIDENCE --> FILES["文件存储<br/>内容摘要 · 原件 · 场景快照 · 成果 · 导出包"]
```

**构建业务场景**与**执行任务**分开：前者定义并校验业务规则，后者依照绑定的版本开展工作。模型负责专业推理和协作，服务端负责工具授权、状态转换、版本检查与持久化。

当前实现为 **Rust + axum / rusqlite 后端、React 工作台、Pi Agent 运行时**。工作台、API、SSE 和文件下载统一由 AF 服务提供，默认使用 **8901**；Pi 以本地子进程运行，无需额外监听端口。SQLite 和文件存储均在数据目录内，不需要 Redis 或独立消息队列。

## 部署安装

### 方式一：从源码启动

适用于 macOS / Linux。准备 Git、Node.js 22（最低 20）、pnpm 10.9.0、当前稳定版 Rust / Cargo，以及 C/C++ 编译工具；Linux 还需 `pkg-config` 和 OpenSSL 开发库。真实执行需要模型网络连通和可用凭据。

```bash
git clone https://github.com/IFOSR/agent-fabric.git
cd agent-fabric

# Node 依赖与 Pi 运行时
corepack enable
corepack prepare pnpm@10.9.0 --activate
npm install -g @earendil-works/pi-coding-agent@1.5.0
pnpm install --frozen-lockfile

# 构建工作台、AF 工具扩展与 Rust 服务
pnpm build
cargo build --manifest-path rust/Cargo.toml --release --locked

# 会话密钥需妥善保存，重启时复用
export AF_SESSION_SECRET="$(openssl rand -base64 48)"
./rust/target/release/af-server --config deploy/af.config.yaml
```

访问 **http://127.0.0.1:8901**，注册并登录本地账号。在「设置 → 服务与模型」登记 Provider、服务地址、API Key 和模型，检查连接；再到业务场景中检查专业 Agent、领域规则和交付要求。完成校验、保存后，新建任务、说明需求并上传材料。

模型凭据由 AF 服务端保存，执行时写入 AF 自己的数据目录，独立于用户原有 Pi 设置。仓库里的模型名称只是示例，需换成实际可用的模型。更换 Provider 无需修改业务核心代码。

默认数据目录为 `var-rust/`。在已有部署升级时，先备份数据、构建新版本，停止旧服务，再以**原数据目录、原会话密钥、原端口**启动。无需另开工作台或 API 端口。

### 方式二：Docker Compose

需要 Docker Engine / Desktop 和 Compose 插件。镜像包含工作台、Rust 服务、Pi、业务场景与领域包。

```bash
git clone https://github.com/IFOSR/agent-fabric.git
cd agent-fabric

export AF_DATA_DIR=/opt/af/var
export AF_SESSION_SECRET="$(openssl rand -base64 48)"
# Linux：容器以 UID 10001 运行，需给持久化目录写权限
sudo mkdir -p "$AF_DATA_DIR"
sudo chown 10001:10001 "$AF_DATA_DIR"

docker compose -f deploy/docker-compose.yaml up -d --build
curl --fail http://127.0.0.1:8901/api/health
```

Compose 默认只在主机 `127.0.0.1:8901` 监听。办公网访问可接入现有反向代理，保持 SSE 不缓冲；对外开放前应设置稳定密钥、关闭演示身份登录并核对账号权限。详细配置、容器持久化、PDF 导出和备份恢复见 [部署与运维指南](./deploy/README.md)。

### 常用部署参数

| 参数 | 用途 |
| --- | --- |
| `AF_CONFIG` | 服务配置文件，默认 `deploy/af.config.yaml` |
| `AF_DATA_DIR` | 持久化目录，默认 `var-rust` |
| `AF_HTTP_HOST` / `AF_HTTP_PORT` | 监听地址和端口，默认 `127.0.0.1:8901` |
| `AF_SESSION_SECRET` | 会话签名密钥，部署后保持稳定 |
| `AF_SCENARIO_DIR` | 初次导入的场景目录；后续通过工作台管理版本 |
| `pi.command` / `pi.extensionPath`（YAML） | Pi 命令与 AF 扩展位置 |
| `AF_CHROME` | Chrome / Chromium 路径，用于 PDF 导出；Markdown 下载不依赖浏览器 |

## 开发与验证

```bash
pnpm typecheck
pnpm build
cargo test --manifest-path rust/Cargo.toml --locked
cargo build --manifest-path rust/Cargo.toml --release --locked
```

Rust 测试涵盖场景校验、任务权限、委派与恢复、递归依赖、证据完整性、验收、报告版本和审计。浏览器回归位于 [`rust/e2e/`](./rust/e2e/)，包括执行图、领域冲突处理、材料、交付、审计和报告确认等。

测试替身验证状态和接口行为；真实模型、网络来源和实际业务结果仍须独立验收。历史测试报告保留其当时的版本范围，不代表当前版本全部功能均已验证。

| 路径 | 内容 |
| --- | --- |
| [`apps/workbench/`](./apps/workbench/) | React 工作台 |
| [`rust/src/`](./rust/src/) | Rust API、任务执行、业务治理、证据与持久化 |
| [`rust/pi-extension/`](./rust/pi-extension/) | Pi 的 AF 工具桥接扩展 |
| [`packages/`](./packages/) | 领域知识、业务规则、验收与交付资产 |
| [`scenarios/`](./scenarios/) | 垂直业务场景示例 |
| [`deploy/`](./deploy/) | 容器、运行配置与部署指南 |

## 进一步阅读

- [部署、升级、备份与运维](./deploy/README.md)
- [Rust 开发说明](./rust/README.md)
- [场景包接入参考](./docs/scenario-onboarding.md)
- [领域知识修订与保存校验](./docs/domain-knowledge-review.md)
- [执行图的信息组织](./docs/work-graph-user-view.md)
- [交付与依据](./docs/delivery-workspace.md)
- [审计工作区](./docs/audit-workspace.md)

## License

[Apache-2.0](./LICENSE)
