# 长任务整改验证入口

代码、包与测试已落地。本目录的 [diagnostics.json](./diagnostics.json) 是历史任务冻结草稿的实际隔离预检结果；设计与实施对照见[主方案第 9 节](../../../long-task-domain-package-review-and-remediation-plan.md)。下列命令均在仓库根目录执行。

## 1. 先复验昨晚任务，无需启动服务或调用模型

```sh
python3 scripts/diagnose_frozen_report.py \
  --task task_2bf5f4d3d017 \
  --out docs/validation/2026-11-15/long-task-remediation
```

脚本默认从 `var-rust` 只读备份数据库并复制材料，在临时目录运行当前服务的真实预检代码。原任务的 STOPPED 状态、冻结 revision 和材料不被修改。其他数据目录可传 `--data /绝对路径`。

预期输出：`canPublish=false`、`issueCount=2`、`modelInvoked=false`、`reportCreated=false`。打开 diagnostics.json，应看到经营章节 2024、2025 年物流成本占比的精确 selector、finding、证据及 `OB-OPS-LOGISTICS`。它们引用的是电池研发效率摘录，无法支持 3.49%、4.02% 的物流成本占比。修复前置错绑后，还需继续验证后续门禁。

## 2. 运行确定性回归

```sh
cargo test --manifest-path rust/Cargo.toml --bin af-server --no-default-features
python3 -m unittest discover -s scripts -p test_domain_package.py
pnpm --filter @af/pi-extension typecheck
pnpm --filter @af/pi-extension build
cargo run --manifest-path rust/Cargo.toml --bin af-server -- --validate
```

本轮结果：Rust 134 通过、0 失败、6 忽略；Python 13 通过；扩展类型检查、构建与场景验证通过。网页验证补充的恢复边界和材料表头回归也包含在 Rust 结果中。历史数据回放是忽略测试之一，由第 1 步脚本携带隔离目录显式运行。

重点回归位于 [report_validation_tests.rs](../../../../rust/src/real/report_validation_tests.rs)，使用真实数据库、冻结配置与报告路径，覆盖：

- 草稿完整预检不发布；候选变化拒绝旧摘要；发布后的请求重放只返回原报告版本。
- 递归来源和 review-only 引用定位；证据变化使旧失败缓存失效；旧 claim 没有 quote 时仍返回具体错误。
- 相同依赖重复失败进入持久阻塞；无关计划更新不算进展；错误数量减少算进展；退出和重启不清除阻塞。
- 重启后授权自动合成；用户停止不恢复；未授权不自动合成；已接受结果用 ID 核对消费。
- 单位表头必须是同一材料的真实摘录；research_only 报告不能完成 formal_decision 任务；实质分析遗漏仍拦截，编号差异局部规范化。

## 3. 使用新任务验证新版包

当前 checkout 的 common-credit 为 1.4.0、photovoltaic-credit 为 1.4.1。已有工作空间仅重启不会加载新包；先同步生成新 revision，再启动新版服务并创建新任务：

```sh
cargo run --manifest-path rust/Cargo.toml --bin af-server -- \
  --data-dir var-rust --sync-packages --packages photovoltaic-credit
pnpm dev:server
```

同步命令适用于本次光伏工作空间，会将工作空间的包引用设置为 photovoltaic-credit 并解析其依赖；其他组合应传完整包列表。首次使用空数据目录，先按项目常规流程初始化工作空间。本地 `8901` 工作空间已同步生成 `rev_c269b81938461652`；既有网页案例冻结旧 revision。旧任务仍保留各自冻结版本。

检查同步输出中的 `revisionId` 和包版本，确认新任务冻结该 revision。旧任务仍读取原冻结版本，不会因同步而改变期间解释。

新版 common-credit 默认 `completionTarget=research`，光伏信贷包显式覆盖为 `formal_decision`，且保留 `autoCompose=true`。因此，全部发布门禁通过且边界达到正式决策后才会自动合成；仅 research_only 的研究稿可以留档，但不能完成正式任务。新期间契约仅覆盖收入同比与五项行业同比；其余公式继续旧解释。

## 4. 主执行工具调用示例

已有草稿时，对同一候选进行完整预检：

```json
{
  "title": "信用研究报告",
  "assessOnly": true,
  "useDraft": true,
  "sections": []
}
```

调用工具为 `af_report_render`。失败时查看 `issues` 的 section、selector、findingId、inputPath、evidenceId、obligationIds 和 repairAction，只修对应输入、证据或段落。预检不创建报告；没有章节且未选择草稿会返回 `EMPTY_CANDIDATE`。

`canPublish=true` 后保留 title 不变，取返回的 `snapshot.candidateDigest` 发布：

```json
{
  "title": "信用研究报告",
  "useDraft": true,
  "sections": [],
  "expectedCandidateDigest": "<本次预检返回的候选摘要>"
}
```

草稿、证据、需求或相关结果状态变化时返回 `CANDIDATE_CHANGED`，需重新预检。相同候选的重复发布返回同一 `artifactVersionId` 和 `alreadyPublished=true`，不增加报告版本。

冻结交付契约若明确设置 `delivery.autoCompose=true`，完整预检通过后服务端会立即执行上述正式发布路径，并直接返回报告结果，避免把最后一步依赖于下一轮模型推理；若 `completionTarget=formal_decision` 但边界仍是 `research_only`，不会自动发布或将任务标为完成。未授权自动合成时，仍由调用方显式发布。

`af_knowledge_read` 传 `{"kind":"contracts","offset":0}` 可分页查看当前任务冻结的指标、方法和义务引用关系。这是已有规则的只读编译视图，没有另一套需要维护的规则库。

## 5. 无进展行为与验证边界

服务配置 `policies.limits.reportNoProgressLimit` 默认 5，运行时最低 2。相同根因且依赖未变化的失败达到预算后，主执行进入 `RECOVERY_BLOCKED`，未完成的 main 计划节点标为 BLOCKED，保存诊断和成果；重启不会直接解除。可在审计中核对 `report.validation` 与 `report.retry_blocked`。该预算不按推理时长或累计截断次数计数。

本轮已完成确定性故障回归和原任务冻结回放，尚未进行新的整夜模型端到端运行，也没有完成全量业务原文逐条人工迁移。静态检查不等于证明所有自然语言规则零冲突。验证新任务时，应同时核对报告版本、assurance、任务状态和阻塞原因，不能仅以模型仍在输出判断任务成功。

## 6. adam 真实网页案例

已通过实际登录页登录 adam，通过页面创建任务、上传[虚构测试材料](./browser/整改验收样本.txt)、提交需求并确认范围。未拦截网络响应、未写入模拟报告；浏览器脚本的 API 仅用于读取状态和核对实际交付。脚本不保存账号密码，登录凭据只存放在仓库外的临时目录。

- 页面入口：<http://127.0.0.1:8901/?task=task_e32f03ccfc6e>。
- 测试输入：2023—2025 收入 8,000、10,000、12,000 万元；同比应为 25%、20%。同时核对人民币原值应为 8,000 万、1 亿、1.2 亿元及真实 `sourcePeriod`，不能只看同比恰好正确。
- 资料明确不提供物流成本及其余主要业务数据。保留八章、95 项义务，真实缺口不得冒充已核实数值或正式授信结论。
- 执行脚本：[long_task_remediation_browser_check.mjs](../../../../rust/e2e/long_task_remediation_browser_check.mjs)；实际页面状态及截图位于 [browser](./browser/)。最终网页验收 **PASS**，结果见 [browser-results.json](./browser/browser-results.json)，实际下载的 [Markdown](./browser/actual-report.md) 与 [PDF](./browser/actual-report.pdf) 均已核对。

最终交付记录：

| 检查项 | 实际结果 |
|---|---|
| 报告与任务状态 | 北京时间 2026-11-15 13:21:40 发布唯一 v1：`artv_c1ece1a8c1f6`；任务为 REVIEWING，主执行 IDLE，无待答请求；未代替用户确认报告 |
| 结构与履约 | 八章、95 项义务；92 gap、3 policy_pending、0 unaddressed。3 项待政策确认分别为收入同比及两个财务事件；这些是整项义务状态，不表示收入原值和计算未验证 |
| 金额与来源期间 | 2023/2024/2025 原值为 80,000,000 / 100,000,000 / 120,000,000 元；同比 25% / 20%；前期来源保留 2023 / 2024，分析期为 2024 / 2025 |
| 单位与缺口 | 引用同材料真实“单位：万元”表头；物流成本未生成数值 claim，保持明确缺口；无联网工具调用 |
| 用户页面 | 实际点击分页遍历全部 95 项，展开计算链，核对来源期间和单位表头；390×844 无横向溢出，无页面 JavaScript 错误；Markdown/PDF 均从页面下载 |
| 发布一致性 | `canPublish=true`，`decisionBoundary=research_only`；重复只读验收仍仅一个报告版本；assuranceDigest 为 `0cbcf485e37e8fdea62ddb2ec177f97b9e4a8910de9d562bc0d13b18e07645dd` |
| 历史任务 | `task_2bf5f4d3d017` 仍为 STOPPED，没有恢复原执行 |

只读数据库核对见 [execution-validation.json](./browser/execution-validation.json)：完整预检共 10 次，由原值单位错误到局部内容/实质分析/履约评估修订，最终通过；本次没有触发无进展阻塞，不能将它当作该故障分支的真实模型验证。有限重试和截断故障分支另由确定性回归覆盖。创建任务到发布包含修复和服务重启时间，不计为纯模型耗时。

网页验证已经发现并修复三类回归：

1. 自动恢复错误跨越 REVIEWING 用户复核边界。旧报告缺少结果消费 ID 时，不得据此重新启动待复核任务；监督只处理 ACTIVE。修复前两条旧待复核任务被误续跑，已终止误执行并恢复 REVIEWING，保留过程审计；历史 STOPPED 任务始终未恢复。
2. `af_material_read` 忽略 `focus`，只为首个长句生成证据，无法可靠获得短单位表头。现按真实匹配行返回定位证据；不存在的关键词不会借用首句。finding 提交与报告发布复用相同单位来源核验。
3. 无单位数值行被当作人民币元，万元金额少一万倍仍可能得到正确同比。现要求连续摘录或同材料表头明确倍率，并按唯一倍率核对原值；不允许裸数直接标记 cny。

页面同时将规则 `fail` 从“冲突”更正为“未通过”，并直接展示分析期间、来源期间、原文和单位证据，避免将单项失败误读为规则互相矛盾。

为了部署这些在真实运行中发现的修复，案例执行期间重启过服务；保留原案例、草稿与 finding，让现有恢复机制继续执行。这是有修复介入的真实案例，不是零介入的整夜稳定性验证。
