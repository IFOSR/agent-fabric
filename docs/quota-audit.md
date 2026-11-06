# Agent 执行额度审查

审查日期：2026-11-05。以下保留修复前的审查事实；修复结果见文末「处理清单」。

核对范围：当前服务配置、当前 bank-credit-research 场景及涉事任务的不可变场景快照、AF 调度与工具执行代码、Pi 桥接扩展、提示词、数据库实际失败记录。外部模型服务商的配额不在本仓库中，本次未推断其额度。

## 已发生的阻塞

任务：task_8xtcw5s4uk9o。以下时间为北京时间。

| 时间 | 已验证事实 | 意义 |
| --- | --- | --- |
| 11 月 5 日 12:14:29 | af.delegate 失败：max parallel child executions reached (4/4) | 并发计数包括 ACCEPTED，即使 cleanup_state=RELEASED 仍占名额。已验收释放的四个子执行阻止再次委派，是实现错误。 |
| 11 月 5 日 12:19:26 | 主 Agent 第二代执行 af.web_fetch 失败：11/10 | 本次截图对应单执行抓取额度，调用已经入账后再检查，因此第 11 次直接被拒绝。 |
| 11 月 4 日 22:50:34 | 同一任务记录 execution deadline exceeded | 该任务此前还受到执行超时限制。 |

审查时统计：整个任务共 41 次抓取尝试（38 成功，3 失败），19 次搜索，129 次工具调用；模型账本 140 次、累计输入输出 1,288,843 tokens。当前整任务限额分别为抓取 50、搜索 60、工具 800、模型 400 次与 4,000,000 tokens。此次抓取失败不是模型额度或任务总额度耗尽。

## 直接中止或阻止研究的额度

下表为当前运行配置与涉事场景的有效值，并非仅列 schema 默认值。

| 编号 | 限制 | 当前值/范围 | 实现位置 | 触发行为、问题 | 建议 |
| --- | --- | --- | --- | --- | --- |
| Q1 | maxFetchesPerExecution | 每个 execution 10 次抓取 | deploy/af.config.yaml；rust/src/web.rs | 第 11 次拒绝；主 Agent 与子 Agent 都适用，跨用户消息不会重置 | 取消默认硬门槛，监控异常重复抓取；需要预算时由用户显式设置 |
| Q2 | maxSearchesPerExecution | 每个 execution 15 次搜索 | deploy/af.config.yaml:146；web/service.ts:52 | 第 16 次拒绝；一个执行可能跨多轮修改 | 同 Q1 |
| Q3 | maxFetchesPerTask | 整任务累计 50 次抓取，全部 Agent 共享 | deploy/af.config.yaml:149；web/service.ts:52 | 换执行、重启服务或修改报告仍累计，不能恢复任务总额度 | 取消默认终身累计硬停；如需预算，应明确任务/轮次范围 |
| Q4 | maxSearchesPerTask | 整任务累计 60 次搜索，全部 Agent 共享 | deploy/af.config.yaml:148；web/service.ts:52 | 历史研究和后续修改共同消耗 | 同 Q3 |
| Q5 | maxToolCallsPerExecution | 每执行 100 次全部 AF 工具 | deploy/af.config.yaml:134；governance/policy.ts:86 | 查询上下文、进度、提交结果、生成报告等也一起计数；达到后甚至无法正常提交已有成果 | 移除统一硬次数上限；异常循环检测应针对具体行为，收尾工具不应被锁死 |
| Q6 | maxToolCallsPerTask | 整任务 800 次全部 AF 工具 | deploy/af.config.yaml:135；governance/policy.ts:98 | 多 Agent、多轮修改、失败调用共同累计；无每轮重置 | 取消默认硬停，保留统计和用户可选成本策略 |
| Q7 | maxModelCallsPerTask | 整任务 400 次模型账本记录 | deploy/af.config.yaml:136；core/coordinator.ts:2203 | onUsage 超限后 abort 当前执行；这是 AF 账本口径，不保证等同供应商计费请求数 | 改为用户显式预算或提示，不应隐式决定复杂任务必须结束 |
| Q8 | maxModelTokensPerTask | 整任务 4,000,000 输入+输出 tokens | deploy/af.config.yaml:137；core/coordinator.ts:2203 | 输入 token 反复携带上下文也累计；后续修改不重置；超限后 abort | 保留成本可见性；硬停止需用户主动配置，并支持续用 |
| Q9 | executionTimeoutSeconds | 2,400 秒，即 40 分钟 | deploy/af.config.yaml:132；scenarios/bank-credit-research/scenario.yaml:105；pi/runtime.ts:200；governance/policy.ts:104 | 运行时自进程启动倒计时，到点发 abort；工具入口还检查数据库 deadline。等待/空闲不暂停运行时计时器 | 移除以进程寿命衡量任务进展的超时；改为可恢复的无进展检测 |
| Q10 | requestTimeoutSeconds | 普通提问/审批 20 分钟；范围确认至少 30 分钟 | deploy/af.config.yaml:133；core/coordinator.ts:171、1047、1569；core/human.ts:272 | 到期卡片变 EXPIRED，后续答复被拒绝；不是调用次数额度，但会阻断长任务 | 普通澄清建议持久等待或允许重新激活；时效敏感的审批单独处理 |
| Q11 | maxParallelChildren | 当前最多 4 个子执行 | deploy/af.config.yaml:131；governance/policy.ts:118 | 满额直接拒绝、不排队；查询错误地把已完成且释放的 ACCEPTED 以及已提交释放的 SUBMITTED 也计入 | 保留真实并发限制，修复计数并让超出并发的工作排队，不应限制累计 Agent 数 |
| Q12 | 主 Agent 提示词预算 | 每个 part 建议 6 次搜索、6 次抓取；3–6 条核心结论 | scenarios/bank-credit-research/prompts/main.md:46 | 提示词要求达到预算就提交并把剩余问题列为 unresolved，硬额度未到也可能提前结束研究 | 删除固定次数/结论数量作为完成标准，以验收条件和证据充分性收尾 |
| Q13 | 财务、行业 Agent 提示词预算 | 搜索最多 5–6 次，抓取 6–8 次 | scenarios/bank-credit-research/prompts/financial.md:27；industry.md:19 | 专业 Agent 也被文字指令提前限制 | 同 Q12 |

Q1–Q4 的计数基于 tool_calls 全部记录，不过滤成功状态。HTTP 404、网络失败、同一来源换 focus 重抓，以及超过 web 配额而失败的新调用，都会累计；若使用同一已完成 toolCallId，内部接口会直接回放结果，不重复入账。

web/service.ts 的错误文案无论触发单执行还是整任务额度，都声称“this execution”，只显示执行计数。这可能误导模型以为换执行即可恢复。文案还明确要求“提交已有证据，把剩余问题列为 unresolved”，直接诱导降级交付。

通用工具预算检查在入账前，因此已达到 100/800 时会阻止新增 tool_calls 记录；不能将这一点与 web 额度的先入账后检查混淆。

## 限制资料获取与读取的边界

| 编号 | 限制 | 当前值 | 实现位置 | 判断与建议 |
| --- | --- | --- | --- | --- |
| D1 | 公网单次响应大小 | 6 MiB，搜索和抓取共用 | config.ts:66；web/ssrf.ts:99 | 对完整年报 PDF 偏小；超过会直接失败。保留大小保护，但按文档类型配置并支持流式下载，不能把它当成资料缺失。 |
| D2 | 搜索/抓取请求超时 | 搜索 25 秒，抓取每一跳 30 秒 | config.ts:64；web/ssrf.ts:68 | 有必要避免连接挂死，但应允许合理重试/续传，并与研究总预算分离。 |
| D3 | 单次搜索条数 | 默认 8，硬上限 10 | config.ts:67；tools/registry.ts:90；web/search.ts:28 | 没有对 Agent 暴露搜索分页，复杂检索要换查询且继续消耗额度。建议保留单页大小，支持分页。 |
| D4 | 网页摘要长度 | 默认请求 12,000 字符，上限 40,000 | web/service.ts:142；tools/registry.ts:101 | 仅为返回片段，不是全文；仅修改配置无法突破 schema 的 40,000。建议提供已缓存文档分页读取。 |
| D5 | 提取证据片段 | 最多 24 块，每块截取 1,600 字符；focus 最多 12 个词 | web/extract.ts:117；web/service.ts:139 | 长年报只能看部分内容。focus 命中分支不使用 maxChars；无命中分支统计原行长度而非截取后的返回长度，因此并非精确字符预算。建议按页/章节读取，修正截取语义。 |
| D6 | PDF/HTML 提取正文存储 | 前 2,000,000 字符 | web/service.ts:121；web/extract.ts:78 | 极长文件可能被截断。保留资源控制需显示截断并支持继续读取；不是当前 11/10 的原因。普通文本/JSON 不走同一截断分支。 |
| D7 | 上传材料读取 | 只返回前 120,000 字符，无 offset/page 参数；返回的 evidence quote 截到 500 字符 | core/coordinator.ts:1833；tools/registry.ts:88 | 长材料后半段无法用同一读取接口翻页获取。建议增加分页；500 字符是返回预览限制，存储证据有单独 4,000 字符截断。 |
| D8 | 上传材料大小 | 单文件 32 MiB；每请求最多一个文件 | app.ts:23；core/materials.ts:53 | 合理资源保护，但大年报可超限。网页逐文件上传，因此“每请求一个文件”不是用户只能上传一份。建议可配置和分块上传。 |

额外放大问题：web.fetch 总是先请求网络、解析，再检查已存来源是否可复用；“复用”只避免重复存储，并不避免下载和额度消耗。af.material_read 又明确拒绝 kind=web_source（core/materials.ts:127），当前工具集未提供已缓存网页正文的分页读取。这会迫使 Agent 反复抓同一份年报才能查看不同内容。

## 应保留但可改进的工程限制

| 项目 | 数值/现状 | 位置 | 判断 |
| --- | --- | --- | --- |
| 消息投递次数 | 最多 20 次；目标不可用时第 3 次即 FAILED；调度周期 400ms | dispatch/dispatcher.ts:10、29、96、145 | 应保留有限重试，但需要退避/排队/恢复。过快消耗重试会把暂时不可用变成永久失败。 |
| Pi 命令响应超时 | 默认 30 秒；get_state 与 abort 5 秒；prompt/steer 用 startupTimeoutMs=30 秒 | pi/runtime.ts:189、300、334、374 | 这是命令应答超时，不是完整推理时限；应保留。 |
| Pi 桥接 HTTP 超时 | 30 分钟 socket timeout | rust/pi-extension/af-extension.ts | 不是总研究时限；保留，但等待用户的流程不宜依赖长连接寿命。 |
| 执行令牌过期 | 6 小时，生成时设置 exp，未发现自动续签流程 | config.ts:43；core/auth.ts:104 | 是认证生命周期，不建议取消；长任务需要续签。 |
| HTTP 请求体 | 公共 API 32 MiB、内部 API 4 MiB | app.ts:16、65 | 必要的内存保护；特别大的报告/工具参数可以用对象引用传输。 |
| Pi JSONL 单条记录 | 阈值 8×1024×1024，实际比较 JS 字符串长度 | pi/runtime.ts:8、140 | 必要传输边界；超长一行会记告警并跳过处理，不等于研究次数额度。 |
| 工具结果内联存储 | 32 KiB，超出存 blob 引用 | api/internal.ts:9、224 | 不是丢弃结果或模型阅读额度；读取会还原，不应误删。 |
| 重定向跳转 | fetch 循环最多 5 个 HTTP 请求 | web/ssrf.ts:67 | 防循环且逐跳验证地址；保留。SSRF 的公网地址校验也应保留。 |
| 场景文件大小 | 单文件 4 MiB、整包 32 MiB | scenarios/loader.ts:25 | 是场景快照资源限制，非年报上传限额；Skill/知识库变大时可配置。 |
| Docker worker | 内存 1 GiB、CPU 1 核、PID 256、/tmp 与 /home/af 各 64 MiB | pi/runtime.ts:35 | 当前使用 local，故本次不生效。容器部署解析大 PDF 时可能偏小，应按任务分配。 |
| 停止/关机 | stopGraceMs 5 秒；服务关闭 watchdog 8 秒 | config.ts:100；index.ts:44 | 仅关闭清理，不限制正常研究时长。 |

## 只是显示、配置元数据，或没有真正接入执行的项

- 截图“最近 12 次工具调用”：components.tsx:484 的显示裁剪，不是工具调用总额度；服务端快照最多带最近 30 条工具活动。
- 页面快照：消息最近 300 条、审计最近 300 条、确认卡最近 100 条；任务列表最多 200 条；审计查询默认 200/最多 1,000 条；SSE 重放最多 2,000 条。这些影响历史可见性，不直接停止模型。
- 模型 Profile 的 maxTokens=8192：目前只存储/显示，没有传入 Pi 的模型启动参数，不是本次停止原因。之前从添加模型表单中移除这项，不代表取消了任务累计 token 上限。
- retentionDays=90：仅看到配置定义，没有找到实际清理调用；不能据此宣称历史 90 天后自动删除。
- UsageMeter.reserve / PolicyEngine.assertModelBudget：预留预算方法存在，但未找到业务调用；当前真实路径是在 onUsage 回报后检查并 abort，所以不是严格的逐次模型调用前授权，也不能保证准确卡在 400/400 万而不超出。

## 配置层级和恢复问题

1. 总策略在 deploy/af.config.yaml，省略配置会回到 config.ts 的更小默认值：并发 2、执行 30 分钟、用户等待 15 分钟、每执行工具 60、整任务工具 300、模型 200 次/200 万 tokens。直接删 YAML 字段不会取消限制。
2. 场景还声明并发、执行超时、用户等待超时；PolicyEngine 取服务端与任务场景快照中较小值。bank-credit-research 为 4/40 分钟/20 分钟；bank-credit 为 2/30 分钟/15 分钟；tender-bid 为 3/40 分钟/20 分钟。
3. 运行时固定计时器却只使用服务端 executionTimeoutSeconds，与按场景取较小值的数据库 deadline 不是同一套计时逻辑。主 Agent 每次 onRunStart 更新数据库 deadline，但运行时计时器不随其重置；等待用户、空闲也不暂停该计时器。
4. 配置 schema 将多数额度定义为正整数，没有 unlimited/null/0 表示关闭的机制；若要取消，需改配置语义和执行逻辑，不能只填 0。
5. 额度统计按 execution_id 或 task_id 查询持久数据库，没有“用户提出修改 → 新研究轮次 → 分配新预算”机制；同一执行继续消息不会重置。
6. 重新委派/恢复生成新 execution 只能改变执行级计数，任务级计数仍保留。重启本身不是额度恢复方案。
7. 提示词、工具清单及场景限制随任务快照固定；仅改场景源文件不会自动修改历史任务使用的提示词。总策略/网页额度则来自服务加载的配置。
8. 没有找到供用户“继续执行/追加预算”的设置或接口。当前超限后直接要求收尾，缺少可恢复的暂停状态。

## 建议处理顺序

- 优先修复并发名额计数错误，这是缺陷，不是预算偏好。
- 取消固定检索/抓取次数与提示词次数要求，以证据是否覆盖任务验收条件判断完成。
- 取消统一工具次数硬停，至少确保提交结果、保存进度等收尾路径不被阻断。
- 模型成本改为可见、可选、可续的用户预算，不默认强制终止多轮任务。
- 将进程寿命超时改为停滞检测，将普通澄清卡改为持久等待。
- 补齐年报下载大小、缓存全文分页读取与失败重试，避免额度取消后仍被资料读取路径卡住。
- 保留真实并发、单次网络超时、内存/文件大小、权限和证据一致性检查；它们需调整机制或参数，但不是固定研究次数。

## 处理清单（2026-11-05）

用户决定：取消模型调用数和累计 token 上限，子 Agent 并发设为 10，其余按审查建议改进。以下为已实现行为。

| 对应项 | 处理结果 | 主要实现 |
| --- | --- | --- |
| Q1–Q8 | 移除执行级/任务级搜索、抓取、工具、模型次数以及累计 token 硬停止；继续记录用量和成本。旧数字配置解析为 null，不会重新启用上限。 | config.ts、governance/policy.ts、core/coordinator.ts、web/service.ts |
| Q9 | 无总执行时长上限；仅运行中连续 30 分钟无输出/事件进展才暂停。空闲和人机问答等待不计时。主执行可继续，停滞子执行释放资源并通知主 Agent 恢复。 | pi/runtime.ts、core/coordinator.ts |
| Q10 | 普通问题持续等待；重启后保留答复入口，并将答案交给恢复的主 Agent。审批独立设置为 24 小时；重启后仍要求动作复核。 | core/human.ts、services.ts、core/coordinator.ts |
| Q11 | 并发为 10，仅计真实未释放资源；第 11 个起持久化排队。执行、上下文和排队记录原子提交，释放名额后启动。停止/取消/替换计划不会误启动旧队列。 | governance/policy.ts、core/coordinator.ts、db/schema.ts |
| Q12–Q13 | 删除每部分 6 次检索/抓取、5–6 次搜索、6–8 次抓取、3–6 条结论等提示词限制，完成标准回归验收要求和证据覆盖。平台规则覆盖旧任务快照中的预算文字。 | scenarios/bank-credit-research/prompts、pi/prompts.ts |
| D1–D2 | 普通网络响应 32 MiB，PDF 128 MiB，可配置；抓取每次 120 秒，408/429/常见瞬时 5xx 和网络错误自动重试两次。保留逐跳公网校验和大小边界。 | config.ts、web/ssrf.ts |
| D3 | 搜索支持 page，单页 1–50 条（默认 10）；返回下一页提示。Bing HTML 检索仍依赖上游页面实际结果。 | web/search.ts、web/service.ts、工具 schema 与 Pi 桥接 |
| D4–D7 | 正文不再截断至前 200 万字符。字符 offset、nextOffset、totalChars 明确可继续读取；每页最多 120,000 字符。focus 定位后也遵守页大小。证据保留准确行号和字符区间，长单行不丢尾部。 | web/document-page.ts、web/service.ts、core/materials.ts |
| 缓存重复抓取 | 一天内 URL 优先直接读取已保存正文；refresh=true 强制更新。af.material_read 可读同任务 web_source，换位置无需重新下载；跨任务访问仍拒绝。 | web/service.ts、core/materials.ts、core/coordinator.ts |
| D8 | 上传默认 128 MiB 且可配置；上传 PDF 可抽取全文并缓存后分页阅读。普通文本同样可读到末尾。 | app.ts、config.ts、core/materials.ts |
| 消息投递 | 排队、启动中、忙碌不消耗重试次数；发送故障使用 1–60 秒指数退避，最多 20 次；终止执行的消息明确失败。 | dispatch/dispatcher.ts |
| 凭证 | 保留有限有效期，扩展定期自动续签，等待用户期间也续签；续签验证任务、执行、代次和释放状态。 | rust/src/api.rs、rust/src/auth.rs、rust/pi-extension |
| Docker | 默认提升为 2 GiB / 2 CPU / 每个临时目录 256 MiB，并可配置。保留 PID 限制和只读容器；当前本地运行不受 Docker 数值影响。 | config.ts、pi/runtime.ts |
| UI | 模型调用/token 显示“不限”，队列显示“排队中”，永久问题显示“持续等待回复”，并发显示 10。 | workbench/components.tsx、App.tsx |
| 旧任务迁移 | 清除旧执行 deadline，待答普通问题改为持续等待；部署策略覆盖旧场景的并发和额度。历史审计与已失败记录保留，不伪造任务成功。 | db/schema.ts migration 5、policy.ts |

### 保留的边界与适用范围

- 角色工具权限、任务资料隔离、证据校验、归档审批、SSRF/逐跳地址校验继续保留；这些不是研究次数预算。
- 单次请求/文件大小、单次命令应答超时、传输记录大小和并发限制仍用于保护服务。长文档通过分页继续读取，不以单页大小截断总研究。
- 页面最近活动/历史列表分页属于展示边界；模型 profile 的 maxTokens 仍是既有元数据，不是 AF 累计 token 限制；retentionDays 仍未接入自动删除。
- 场景包 4 MiB/文件、32 MiB/包属于部署输入校验，不适用于年报或用户资料。
- 不变快照保留原样；每次启动执行附加最新平台规则，明确旧提示词预算失效。
- 排队尚未启动的执行可跨服务重启继续；已认领/可能启动的执行遇重启标记 UNKNOWN 等待恢复，避免自动重复有副作用的工作。
- 外部模型供应商配额、模型自身上下文长度、公开网站访问策略不由本服务控制。

### 验证

回归覆盖旧数字配置无效、大 token 用量不触发 abort、过期 deadline 不阻止工具、十并发及第十一项排队、释放历史名额、停止队列、排队期间不消耗消息重试、长文档 Unicode/长单行完整读取、缓存/显式刷新、跨任务隔离、搜索分页、上传 PDF 抽取缓存、问题长期等待及重启答复、凭证续签与释放后拒绝、无进展检测暂停/重置、人机等待排除、网络瞬时错误重试、响应大小区分与私网重定向拦截。同时运行原有报告、证据、权限、设置和审核端到端回归。

验证结果：44 项自动化测试全部通过，`pnpm typecheck`、`pnpm build`、`git diff --check` 通过（Rust 版回归见 `rust/e2e/run_all.sh`）。浏览器确认“不限”、并发 10、排队中和持续等待回复的展示，无页面异常。

已备份数据库并更新本地服务 `http://127.0.0.1:8901`，migration 5 已应用。实际核对涉事任务 `task_8xtcw5s4uk9o` 的返回策略为模型调用 null、累计 token null、每执行工具调用 null、并发 10；旧 deadline 已清除。验证未向真实任务发送研究指令，也未改写历史报告。
