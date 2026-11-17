# 第二阶段分工决策补充验收

日期：2026-11-17。范围：[自做与委派选择依据](../../../../agent-module-execution-choice-supplement.md)。这是第二阶段的增量验证，不替代原阶段验收或其他审查问题的修复记录。

## 实现

- 统一通用主 Agent 提示及五个场景的分工原则；按能力、权限、独立交付边界、依赖及协作收益选择，派发失败不能自动变成自做授权。
- 新增可选 `decisionReason`，落入既有 task_specs.basis；计划返回、派发提示、历史审计和工作台节点详情均可追溯。省略兼容旧调用，错误类型及空白拒绝。
- 分工说明不参与契约内容摘要；实际负责人、模式、输入及标准仍参与，避免仅补理由使已完成工作失效。
- 冻结模块新增可选 `requiresIndependentReview`，默认关闭且省略序列化。启用后须有非 main 执行角色，规划禁止 main 自做自验，使用既有委派提交与主 Agent 验收链路。
- 更新 v4 第4.0节及第二阶段说明；保留原四阶段实施顺序和后续范围。

## 检查结果

| 检查 | 结果 |
| --- | --- |
| `cargo test --manifest-path rust/Cargo.toml --bin af-server execution_choice -- --nocapture` | 新增 4 项通过 |
| `cargo test --manifest-path rust/Cargo.toml --bin af-server` | 256 passed / 0 failed / 7 ignored |
| workbench：`npx tsc --noEmit` | 通过 |
| workbench：`npm run build -- --outDir /tmp/af-execution-choice-workbench-build` | 通过，隔离构建输出 |
| Pi extension：`npm run typecheck`、`npm run build` | 通过，已重建 af-extension.cjs |
| `git diff --check` | 通过 |

完整 Rust 回归输出：[rust-tests.txt](rust-tests.txt)。该输出包含工作区已有的第二阶段修复及测试，本次新增项以 `execution_choice` 标识，不能把其余改动归因于本项补充。

新增测试覆盖旧调用兼容、理由存取及快照、已完成结果保留、真实输入变化失效、错误理由不替换计划、允许角色与独立复核不能被理由覆盖，以及新增构建字段的兼容序列化。

## 边界

本次未重启服务、未修改运行数据库或已有任务的冻结配置、未自动重规划或激活新的领域版本。前端构建输出到临时目录；当前网页不会仅因刷新就获得全部新能力。

本次验证是代码及工具级回归、类型检查与构建；未新增真实模型分工效果评估或浏览器端到端验收。独立复核标记只表达允许的非 main 角色执行、主 Agent 验收，不代表人工审批、法定资格校验或任意指定审核者已经实现。
