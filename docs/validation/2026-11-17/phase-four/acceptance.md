# 第四阶段验收记录（限定范围）

日期：2026-11-17。验收对象：方案第 10 节“以实验案例验收架构流程”。本记录只对下列限定案例、材料和交付形式负责。

## 结论

**第四阶段限定案例通过；v4 代码修复已完成，生产级验证边界仍在。**

> 2026-11-17 系统复核见 [system-review/resolution.md](../system-review/resolution.md)：R01—R13 已修复并加入常规回归（295 passed），原始 17 个反例均不再复现；A01—A05 已收口或基本收口，A06 已加屏障检查和写入后复核，但仍未做生产并发压测。**下表 C1—C4、F1—F3 已在修复后的代码上重跑**；F4 的接管证据采集于修复前，作为过程证据保留，尚需最终代码下的接管案例。

同一套通用框架分别在两个隔离环境运行：

- 信贷限定案例：`credit-build-validation@1.0.0` 的 `liquidity` 模块，仅流动比率；评分、准入、正式额度按构建问题 `EXP-ADMISSION-VERSION` 排除。
- 非信贷案例：`food-cold-chain@0.2.0` 的 `assessment` 模块，仅单趟冷链运输温度验收；不扩展为食品质量全项或监管放行。

两个案例均从网页登录、创建任务、上传材料、提出需求开始，完成（或明确接管）执行、提交、验收、交付、下载；问答/计算/材料检查不生成报告，文档经用户确认后才进入 `DELIVERED`。

不通过或未覆盖的范围见文末“边界”。

## 一、基线

- 候选代码 HEAD：`f3594a9b6140e0c6fd6f195eef63300f7da5aafc`
- 工作区有 119 个未提交文件；**代码尚未冻结**。
- 关键文件哈希、领域 revision/摘要、模型和配置：[baseline.md](baseline.md)、[SHA256SUMS.txt](SHA256SUMS.txt)。
- 常规 Rust：**295 passed / 0 failed / 8 ignored**（[rust-tests.txt](rust-tests.txt)）。
- 第三阶段复核反例 **10/10**，启动前核对 **3/3**：见 [edge/](edge/)。
- 定向边界测试 **20/20**：[edge/targeted-tests.txt](edge/targeted-tests.txt)。
- 第二阶段、第三阶段浏览器验收在本次代码上重跑通过：见 [env/phase-two-server.log](env/phase-two-server.log)、[env/phase-three-server.log](env/phase-three-server.log)。

## 二、隔离环境与真实执行

| 项目 | 信贷 | 冷链 |
|---|---|---|
| 数据目录 | `/tmp/af-phase4-credit` | `/tmp/af-phase4-food` |
| 端口 | 18930 | 18931 |
| 账户 | `phase4credit` | `phase4food` |
| 场景 | `credit-build-validation` | `food-cold-chain` |
| 领域 revision | `rev_39ec1cecf93aebda` | `rev_42286f110be052da` |
| 构建有效摘要 | `dc2fe198…` | `0f13ffee…` |
| 模型 | `deepseek-flash` / `deepseek` | 同左 |

两个目录独立 SQLite、独立材料与快照；未写入正式 `var-rust` 任务，未预填已验收结果。模型为真实 `pi --mode rpc`，不是 simulated。

## 三、真实案例结果

| 案例 | 任务 | 形式 | 结果 | 耗时(s) | 关键证据 |
|---|---|---|---:|---:|---|
| C1 信贷问答 | `task_28638557010f` | answer | DELIVERED，1.21 倍，无报告 | 30 | [cases/credit/answer-fixed](cases/credit/answer-fixed/) |
| C2 信贷计算 | `task_da0128156dc1` | calculation | DELIVERED，SELF | 71 | [cases/credit/calculation-fixed](cases/credit/calculation-fixed/) |
| C3 信贷材料检查 | `task_ade8815a1760` | material_check | DELIVERED，无报告 | 136 | [cases/credit/material-check-fixed](cases/credit/material-check-fixed/) |
| C4 信贷文档（最终） | `task_764a20b16afe` | document | DELIVERED；模板/数值检查通过 | 302 | [cases/credit/document-fixed](cases/credit/document-fixed/) |
| F1 冷链材料检查 | `task_4bb8327fc08e` | material_check | DELIVERED，9.1°C > 8°C | 176 | [cases/food/material-check-fixed](cases/food/material-check-fixed/) |
| F2 冷链委派材料检查 | `task_b57ea4e6784d` | material_check | DELIVERED；domain-reviewer 一次返工后 ACCEPTED | 796 | [cases/food/material-check-delegated-fixed](cases/food/material-check-delegated-fixed/) |
| F3 冷链文档（最终） | `task_5e64b3fa86bb` | document | DELIVERED，9.1°C，模板小节/表格通过 | 148 | [cases/food/document-fixed](cases/food/document-fixed/) |
| F4 冷链文档 + 显式接管 | `task_1b9b8117e2a4` | document | DELIVERED；计划 v2 记录接管理由 | 480.6 | [cases/food/document](cases/food/document/) |

耗时口径见 [timing.md](timing.md)；C4 的 858 秒包含一次双单位冲突返工，不能当作无返工性能数据。

## 四、从网页执行的完整链路

### 信贷

1. 网页登录 `phase4credit`，新建任务，通过文件选择上传 `financial-summary-2025.txt`。
2. 发送需求；任务材料版本、需求版本、场景 revision 随任务冻结。
3. C1 无计划、无子执行，主 Agent 直接答复；只生成 answer，无报告 artifact。
4. C2 规划单节点 `calc-current-ratio`，合同 `ct_13e8d7835711d9e177ee`；主 Agent 自做并用 `af.deliver_self` 记录 `self_verify`；结果含公式、输入、复算、标准逐项回应。
5. C3 规划材料检查节点，输出检查项与缺口；不生成报告。
6. C4 规划 `n1_liquidity_calc`（`financial-analyst`，委派）和 `n2_assemble`（main，自做）：
   - `financial-analyst` 提交 CA/CL/流动比率及证据；
   - 主 Agent 逐项验收；第一次因同一结果内 cny 与万元双单位并存被组装门禁拒绝，记录 `decision=rework` 并退回责任方；
   - 重提后 `ACCEPTED`，主 Agent 组装短文档；
   - 网页下载 Markdown 与 PDF；
   - 在“执行图 → 用户复核交付”点击“确认交付无误”，completion 变为 `DELIVERED`。
7. 最终文档含 CA=1,210,000,000.00 元、CL=1,000,000,000.00 元、1.21 倍、主体/期间/口径/来源/局限；无占位符、无评分/准入/授信扩展。
8. 完整工具调用、模型用量和审核事件见 [cases/credit/document-v3/audit.json](cases/credit/document-v3/audit.json)。

### 冷链

1. 网页登录 `phase4food`，新建任务，上传运输记录 CSV。
2. 首次需求触发范围确认点；网页点击“按此范围执行”，记录用户等待约 1.5 秒。
3. F1 主 Agent 自做材料检查：最高 9.1°C，8°C 演示条件判定超限，列出 8.4/8.8 越限读数和缺失材料；无报告。
4. F2 明确要求委派：`domain-reviewer` 完成核查并提交，主 Agent 逐项验收（`ACCEPTED`），再以 `material_check` 交付；非报告任务仍走同一标准。
5. F3 主 Agent 直接完成温度验收短文档：9.1°C、规则 fail、缺失材料、来源索引；下载 Markdown/PDF 并确认。
6. F4 为显式接管边界：委派执行长时间无 result 返回，主 Agent 在计划 v2 的 `decisionReason` 记录原因并改由 main 自做；旧契约提交被服务端拒绝，接管后重新核验并交付。
7. 完整审计事件见 [cases/food/document/audit.json](cases/food/document/audit.json)，其中包含 `tool.failed`（旧契约提交被拒）和 `plan.updated`（接管理由）。

## 五、四种交付形式

| 形式 | 信贷 | 冷链 | 结果 |
|---|---|---|---|
| 问答 | C1 | — | 无报告、无数值虚构；答案可追溯到 claim/证据 |
| 单指标计算 | C2 | — | 公式、输入、复算、单位、标准响应齐全 |
| 材料检查 | C3 | F1、F2 | 检查项与缺口；无报告 |
| 文档 | C4 | F3、F4 | 模块组装、Markdown/PDF、用户确认 |

前三类均验证了“不强制生成报告、不触发无关章节/评分要求”。

## 六、自做、混合与接管

- 自做：C1、C2、F1、F3；`self_verify` 明确不是独立审核。
- 混合：C4（financial-analyst 委派 + main 组装）和 F2（domain-reviewer 委派 + main 验收/交付）。
- 接管：F4；计划 v2 写明“原委派执行长时间无 result 返回……显式接管结果包与文档组装，并在交付里如实记录未完成的独立结果级验收”，没有冒充原专业 Agent 已通过验收。

## 七、返工、变化与恢复

- C4 的返工由跨模块/同结果双单位冲突触发：服务端拒绝组装，主 Agent 退回 `financial-analyst`，重提后接受；旧结果保留历史，最终文档使用新版本。
- 已确认内容不可原地改写；修订生成新版本。证据：`confirmed_content_is_immutable_and_revision_creates_a_new_version`。
- 上游变化使直接/间接依赖失效，旧文件不误确认：`upstream_change_marks_delivery_needs_review_and_keeps_artifact`、`self_revision_invalidates_older_pending_downstream`、`review_upstream_revision_must_block_confirmation_of_downstream_document`。
- 重启恢复：`restart_converges_live_executions_to_idle_and_audits_it`、`report_drafts_survive_restart_and_publish_only_complete_current_requirements`、`ordinary_question_answer_recovers_after_restart_once_despite_other_pending_question`；两个隔离服务在案例之间重启后任务/交付仍可读取。
- 本阶段未做真实任务执行中的进程强杀；截断/重启为测试覆盖，明确不是端到端强杀验收。

## 八、跨领域隔离

- 信贷领域只保留 `liquidity`/`STD-LIQUIDITY`；冷链只保留 `assessment`/`OB-FOOD-COLD-CHAIN`。
- 信贷文档不含“冷链/车厢/温度”；冷链文档不含“信用/授信/评分/准入”。
- 切换领域只改场景配置和领域包，不改核心业务分支；`distinct_domain_uses_same_compiler_without_credit_assets` 覆盖编译器隔离。
- 领域快照：[credit-domain.json](env/credit-domain.json)、[food-domain.json](env/food-domain.json)。

## 九、异常与边界矩阵

完整映射见 [case-matrix.md](case-matrix.md)。本阶段实际执行/回归覆盖：

1. 构建冲突/未确认资产不能启用；信贷排除 `score/limit`。
2. 缺验收标准不能正式派发；未验收结果不能完成节点。
3. 内容不合格可退回具体标准；C4 返工记录具体问题。
4. 已接受内容不可原地改写。
5. 上游变化使依赖失效，旧文件保留。
6. 组装冲突退回模块；排版/标题修订不重新研究。
7. 重启/等待用户后可继续；测试覆盖，案例中实际触发范围确认等待。
8. 简单任务直接完成。
9. 混合任务逐项验收。
10. 显式接管保留责任记录。
11. 跨领域不串规则/提示词/文案。
12. 构建问题只登记一次；冻结 revision 前后一致。
13. 同一垂类四种形式。
14. 非报告任务委派仍按标准验收。
15. 工具授权/回执：只覆盖框架测试（`operation_delivery_requires_a_real_completed_receipt`、`tool_denied` 审计）；没有业务写入型工具可做真实端到端。

## 十、问题与修复

详见 [issues.md](issues.md)。本阶段实际发现并修复：

- claim 占位符泄漏到最终文档（P4-1）。
- `celsius` 显示为 `9.1celsius`（P4-2）。
- 文档可省略标准指标数值（P4-3）。
- 构建收窄模块范围时丢失章节证据绑定（P4-4）。
- 冷链缺少构建契约（P4-5）。
- 旧测试对结构化构建的假设（P4-6）。
- 真实案例中审核偏宽（P4-7）。
- 基线未提交（P4-8）。

修复后：295 项常规测试、第三阶段 10/10、启动核对 3/3、20 项定向测试、两个浏览器验收全部通过。

## 十一、耗时与成本

见 [timing.md](timing.md)。摘要：

- 修复后：问答 30s；单指标计算 71s；材料检查 136s（自做）/796s（委派，含一次返工）。
- 修复后：冷链文档 148s；信贷文档 302s。
- 显式用户等待约 1.5s；文档交付后确认 3–5s。
- 审计成本为 0（provider 未返回账单）；token 用量已记录，不能把 0 当作真实成本。

## 十二、边界与未覆盖

- 只有信贷限定 + 冷链两个领域；不覆盖全部领域包，也不覆盖完整信用报告、评分、准入、额度。
- 材料为隔离验收用合成材料，不是上市公司披露或监管事实。
- 未做真实业务写入工具的端到端授权/回执；只覆盖框架测试。
- A06 已加写入后需求复核和触发器屏障测试，但未做生产并发压测、真实强杀/断网、长时间排队。
- PDF 排版耗时未单独埋点；只验证 Markdown/PDF 可下载和关键内容，未做长文长表/图表逐页阅读。
- 食品 F3 正文以规则编号引用 8°C 阈值，未重复数字 8；9.1°C 与 fail 判定已写出。
- 代码已提交到 GitHub（验收记录对应提交 `27887d7`）；尚未打 tag/冻结发布基线。

## 十三、最终意见

在上述限定范围内，第四阶段验收通过：两个领域使用同一通用框架，完成从网页登录到下载的完整流程，覆盖四种交付形式、自做/委派/混合、返工、上游失效、显式接管和跨领域隔离；第二、三阶段回归未破坏。

不把本结论表述为“生产级全量验收”或“所有业务内容均正确”。合成材料、真实写工具、生产并发/强杀、长文 PDF 逐页阅读仍是后续发布验证项。
