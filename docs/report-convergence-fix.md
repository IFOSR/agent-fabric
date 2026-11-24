# 报告组装与返工收敛修复

2026-11-23。原则：业务内容及依据必须有效；排版、图表样式、展示单位不能成为整份报告交付的瓶颈。

## 行为变化

- 图表和正文共用完整指标引用解析，支持期间、口径、findingId；完整引用不会重复追加年份。兼容 column 柱图。
- 比例/百分数及人民币展示单位按明确比例转换，冻结数值不变。无法按原样绘图时，保留所有选定数据及各自的主体、期间、情景、单位，用数据表交付。过长流程图改为完整步骤列表。
- 同一情景存在冲突值、缺少实际绑定数据、引用内部不一致仍然拦截。不同情景不能自动任选一个，也不能用删图隐藏数据问题。
- 提交冻结候选和验收时预检可渲染性，集中返回所有图表的数据问题；可自动处理的展示问题记录在候选 presentationDiagnostics，不要求用户逐条确认。
- apply_requirement 明确区分 changeKind=requirement/revision/presentation。局部内容修订保留需求版本、原契约及验收标准，只重置相关节点及下游；展示调整不改变任务状态，也不重新派发。
- 新旧结果经服务端验证，仅白名单图表样式属性不同且正文、数据、依据、标准及依赖完全一致时，下游仍可使用其历史引用；保存 result.presentation_revision 审计事件，不改写历史快照。证据变化或数值变化仍触发失效。该比较有意保守，无法证明等价的修订仍需复核。
- 同一业务内容的同类确定性组装错误出现两次（一次失败加一次修复重试）后，暂停自动执行，状态显示“报告生成受阻”，保留具体错误与所有成果。无需创建用户确认问题；修复后通过前端恢复。临时网络错误仍走原恢复逻辑。用户明确恢复开启新的重试窗口。
- 模块未就绪时，错误列出节点和依赖原因，避免只有 DELIVERY_MODULES_INCOMPLETE 的笼统提示。

## 当前任务

任务 task_8dcbe2c4c8b7 于 14:23 在旧服务自行生成报告 dlv_2c8e01abdc05，状态 REVIEWING。本修复没有替用户确认、重跑或改写该任务成果。原服务端口保持 8901。

## 验证

- 任务契约、提交、验收、交付与恢复回归：192 passed，4 ignored。显式排除已有失败 every_repo_scenario_exposes_a_responsibility_list：仓库 bank-credit-research 示例有 5 项未解决领域问题，此失败在本次修改前已经存在。
- 图表渲染回归覆盖完整引用、重复年份、多情景、同情景冲突、缺少绑定、多错误汇总、显示单位转换、过长/不齐数据图回退。
- 原任务数据库通过 SQLite backup 复制，在副本只读打开：8 个当前有效模块保留完整正文并成功组装；历史 res_19e8b827d292、res_cb1a56a5f587、res_b09c644e12bb 可直接渲染，无须重新计算或改指标名。
- 浏览器使用原服务及拦截的测试 API，不写真实任务。验证直接/传递依赖、业务变更待复核、服务端确认展示等价后保留完成状态，以及受阻提示和恢复按钮；覆盖桌面、移动宽度。
- 前端及 Pi 扩展类型检查、生产构建通过。

离线回归：

```sh
AF_REPORT_TEST_DB=/path/to/offline.sqlite \
AF_REPORT_TEST_TASK=task_8dcbe2c4c8b7 \
AF_REPORT_TEST_OUTPUT=/tmp/report-preview.md \
cargo test --manifest-path rust/Cargo.toml --bin af-server \
  convergence_saved_task_report_preflight -- --ignored --nocapture
```

该测试不启动 HTTP 端口，不执行模型，不修改任务或验收记录。
