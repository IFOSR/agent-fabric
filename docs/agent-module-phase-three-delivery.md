# v4 第三阶段：结果确认与多形式交付

日期：2026-11-17。对应 [v4 方案第7～9节](agent-module-delivery-and-acceptance-plan-v4.md)及第10节第三阶段。

本阶段把“已验收的模块结果”变成“用户实际收到的交付”。交付不再以发布报告为唯一完成条件：问答、计算、材料检查、操作回执直接交付；只有文档/报告任务才组装文件，并且只能采用已定稿模块。

## 1. 结果定稿：内容与版本一起冻结

`execution_results` 新增：

| 字段 | 作用 |
| --- | --- |
| `content` | 模块正文、结构化数据、表格、图表、检查结果等最终内容 |
| `frozen` | 契约/标准摘要、需求与计划版本、领域 revision、finding 与 claim、证据摘要、规则 ID、依赖结果版本、内容摘要 |
| `revision_of` / `superseded_by` | 修订来源与新版本，保留历史链 |
| `finding_refs` | 结果实际引用的 finding（顶层与逐项回应合并） |

提交（`af.submit_result`）与自做交付（`af.deliver_self`）都可以带 `content`；服务端在事务中写入内容与 `frozen` 快照。后续材料、领域知识或模板变化不会改动已定稿内容。

同一份 `content` 是唯一发布载荷：提交/自做/验收都把 `body/tables/charts` 纳入 quote 和数字检查；正文或表格中的数字必须来自已确认 claim。`content.allowedLiterals` 只用于带出处的日期、编号或标识，且要求明确类型：
- 每一项都必须是结构化对象：`{"type":"date|identifier|code","value":"…","source":"…"}`，`source` 或 `evidenceId` 必须非空，evidenceId 必须属于本任务；
- 日期值匹配 `YYYY`、`YYYY-MM`、`YYYY-MM-DD`、`YYYY年M月D日`；编号值只含字母/数字/`-_.:/#()`，最长 64 字符且必须含字母；
- 纯数值（`"999"`）、业务语句（`"流动比率为 999"`）、带单位/百分号包装的数值一律拒绝；业务数值只能来自已确认 claim。不能检查 summary 却发布另一份正文。

数据库触发器保护已确认内容：

- `execution_results` 的 `content/frozen/findings/evidence_refs/standard_responses/dependency_refs/task_contract_id/standard_digest` 在 ACCEPTED/VERIFIED/SUPERSEDED/STALE/REWORK 后不可更新；
- `deliverables` 的 `content/result_refs/snapshot/digest/form/title` 不可更新。

## 2. 写保护与显式修订

- 已定稿模块不能被主 Agent 或任何工具原地改写；修改必须由责任方提交新版本。
- 同一节点新提交/新自做交付会创建新结果，旧 PENDING/ACCEPTED/VERIFIED 变为 `SUPERSEDED` 并记录 `superseded_by`；旧审核记录、旧内容仍可追溯。
- 委派模块退回后，采用它的交付立即变为 `NEEDS_REVIEW`；旧报告/交付文件内容保持不变。
- 文档交付不允许另行撰写业务正文；结论、摘要和建议必须作为模块先提交并核验，再通过 `resultIds` 采用。

## 3. 按目标选择交付形式（`af.deliver`）

| form | 要求 | 完成方式 |
| --- | --- | --- |
| `answer` | `text` 直接答复 | 任务直接 `DELIVERED`，不产生报告 |
| `calculation` | 引用已验收/已核验结果；结构化数据由冻结 claim/content 生成，不接受另传 `data/text` | 直接交付，不产生报告 |
| `material_check` | 引用检查结果或提供 `checks` 清单 | 直接交付，不产生报告 |
| `operation` | 必须提供实际成功回执 `receipt.toolCallId`；读取嵌套业务状态，要求 HTTP 2xx、无失败标记且显式成功；读取回执不能冒充写入 | 直接交付；说明文字不能代替执行 |
| `document` / `report` | 只采用当前有效的 ACCEPTED/VERIFIED 模块结果；禁止 `text`；生成 Markdown 并登记报告版本 | 先 `REVIEWING`，用户确认后 `DELIVERED` |

交付记录（`deliverables`）冻结：形式、标题、内容、采用结果（resultId/nodeId/version/contractId/standardDigest/deliveryMode/reviewState）、场景与模板摘要、需求/计划版本、操作回执。相同内容重复交付按 digest 幂等返回已有记录。

## 4. 统一完成判定

- **所有形式共用完成门禁**：当前计划不得有未完成节点或待验收结果。中途答复只能作为对话进展，不能结束任务。
- 非文档交付通过门禁后创建即完成：`tasks.status=DELIVERED`，审计 `task.completed`；服务端不再要求发布报告。
- 文档交付生成报告版本后任务进入 `REVIEWING`；用户通过既有复核入口确认，`delivery.confirmed` 与 `report.confirmed` 同时记录，任务变为 `DELIVERED`。
- 快照新增 `completion`：`IN_PROGRESS / AWAITING_USER_REVIEW / DELIVERED / NEEDS_REVIEW`，并给出来源 deliverable、形式和文件版本。页面与后端使用同一事实。
- 执行结束、报告草稿或单个模块完成都不等于任务完成。

## 5. 报告只组装有效定稿模块

`af.deliver(form=document|report)`：

1. 逐个检查 `resultIds`：状态必须 ACCEPTED/VERIFIED，契约仍是当前契约，且是该节点递归有效的当前适用结果。
2. 组装前要求当前计划全部非取消节点已完成、且没有待验收结果。
3. 必需覆盖：计划节点默认 `deliveryRequired=true`，文档必须采用全部必需模块。依赖关系不等于内容覆盖：采用下游综合结论不会自动代表上游财务分析章节；内部步骤必须由规划显式标记 `deliveryRequired=false`，不能凭依赖关系豁免。
4. 跨模块冲突检查：同一 `metric + period + scope + entity` 出现不同数值时拒绝组装，列出涉及的结果 ID，要求退回责任模块修订。
5. 正文只来自模块 `content`（body/tables/charts）；交付器只增加标题、采用模块与版本表、引用来源索引，不新增业务判断。
6. 引用索引使用采用模块的完整 evidenceIds（顶层、逐项回应、finding、frozen），直接证据不会显示为“未引用”。
7. 保存为 `artifact_versions.kind=report`，`meta.moduleAssembly=true`，包含采用版本、标准摘要、结果 ID；用户复核/下载沿用现有入口。

## 6. 最终检查与局部修订

- 组装阶段检查：采用结果有效、依赖递归有效、计划无未完成/待验收模块、无跨模块数值冲突、内容非空。
- 统一失效复验：`revalidate_task_deliveries` 按当前契约、递归有效结果和需求版本重验全部交付，覆盖直接/间接依赖、重规划与需求变化；已交付任务回到 `ACTIVE`，旧文件字节不变。
- 交付生成与用户确认都在写事务内重跑完成门禁/采用结果/需求与计划版本检查；确认接口先复验再允许确认，已确认的幂等路径同样复验。
- 模块退回：采用它的交付变为 `NEEDS_REVIEW`；旧确认不能继续使用。
- 局部修订：只需重新提交受影响模块并重新组装；未受影响模块版本与旧交付内容保留。排版/标题修订生成新的交付版本，采用结果不变，不触发重新研究。
- 快照 `reportReview` 对旧报告继续保持“等待新版”，确认接口拒绝过期交付。

## 7. 交付页面与恢复

工作台“依据与交付”新增交付结果区：

- 完成状态（尚未交付/等待用户确认/已交付/需要复核）；
- 交付形式、标题、状态、下载入口；
- 采用模块表：模块、自做核验/委派验收、结果版本、标准版本；
- 操作回执、计算数据、检查项、答复正文；
- 需要复核的原因、修订来源与 digest。

所有交付保存在数据库中；重启后快照与页面恢复相同状态。相同内容且当前仍有效时可幂等返回；历史内容被重新采用时创建新的交付修订，旧记录保持 SUPERSEDED，不复活、不改写历史。

## 8. 边界

- 本阶段完成结果确认与交付机制；跨领域真实案例、从零完整流程和耗时评估留在第四阶段。
- 旧场景仍可使用 `af.report_render` 的既有报告流程；第三阶段的“只组装定稿模块”由 `af.deliver` 提供，不把旧报告路径追认为已满足模块化组装。
- 跨模块检查是确定性的声明/数值检查；专业解释是否成立仍由主 Agent 按标准判断并留痕。
- 并发方面：交付与确认在事务内重查状态；未进行并发压测，不宣称所有并发路径已证明。
