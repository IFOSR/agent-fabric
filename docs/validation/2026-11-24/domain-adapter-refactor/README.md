# 领域适配边界重构验证记录

日期：2026-11-24。目标：提取业务代码、收紧依赖方向，保留现有光伏信贷行为和结果。本轮没有修改 `packages/`、`scenarios/` 内的业务规则、知识、阈值、模板或测试案例。

## 验证结果

| 检查 | 结果 |
| --- | --- |
| 重构前 Rust 基线 | 509 通过，0 失败，11 忽略 |
| 重构后 Rust 完整回归 | 515 通过，0 失败，11 忽略 |
| 固定业务输出 | 决策、履约状态、报告文字、冲突选项、数字格式、诊断 JSON 与基线一致 |
| 框架独立编译 | `cargo check --no-default-features --locked` 通过 |
| 中性适配器测试 | `cargo test --no-default-features generic_adapter_has_no_business --locked` 通过 |
| TypeScript 类型检查 | `pnpm typecheck` 通过 |
| 默认产品构建 | `pnpm build`、Rust debug/release 构建通过 |
| 通用前端构建 | `AF_VERTICAL=generic` 构建通过，产物不包含抽取出的光伏评分解释和信贷决定组件文案 |
| 依赖边界检查 | `scripts/check-architecture.py` 通过 |
| 源资产交付打包 | 指定信贷场景、4 个依赖包、84 个文件；原字节与摘要保留，拒绝覆盖输出目录 |
| 本机重启验收 | 原 8901 端口、原启动参数和数据目录，登录成功，readiness 为 READY |
| 历史版本完整性 | 重启前后 43 个场景版本的 id/editable/effective 合并内容摘要一致 |

完整回归覆盖构建、冻结版本、委派、返工、模块验收、交付完整性、报告语义、依赖恢复、审计及跨领域样例。固定样例使用合成事实，其中利息保障倍数为 -2.8425 / -3.0302，验证拒绝判定及文字不变，同时覆盖通过门槛、缺证、冲突与口径不一致。没有重新执行客户业务任务，也没有用真实模型重新生成一份报告；模型自由生成文本本身不承诺逐字确定性。

## 浏览器回归

以下 8 组脚本在重构前、重构后分别通过。使用本机原服务端口，API 为脚本拦截的测试数据，不修改真实业务内容。

- `domain_review_browser_check.mjs`
- `work_graph_browser_check.mjs`
- `delivery_workspace_browser_check.mjs`
- `audit_workspace_browser_check.mjs`
- `thinking_browser_check.mjs`
- `report_confirmation_browser_check.mjs`
- `dependency_review_browser_check.mjs`
- `task_view_browser_check.mjs`

## 既有失败与验证限制

额外执行 `scripts/test_domain_package.py`：13 项中 12 项通过、1 项失败。失败为 `test_checked_in_examples_match_intake_and_manifest_file_digests`：冷链示例输入的来源状态为 `pending`，生成资产的对应状态为 `confirmed`。在独立导出的原始 `HEAD`（ec17622）文件上复现同样失败，确认不是本次重构引入。未通过改动业务确认状态或更新预期值掩盖差异。

后续按用户要求修复了这一既有问题：恢复原始生成输入和内嵌 provenance，保留运行资产中的确认状态；将历史代码定制按原提交来源单独登记，补齐包括 `build.yaml` 在内的文件摘要。生成器增加只读 `--verify`，重新渲染基线并检查未登记修改、缺失/新增文件、来源记录与原始输入一致性。原一致性测试保留并增强，Python 回归现为 19 项全部通过；两个示例的完整性检查、AF lint 和共 6 个规则重放案例均通过。工程示例仍有原有的两条待确认来源提示，未改变业务状态来消除提示。详见 `docs/domain-package-generation-spec.md` 中“生成后代码定制的追溯”。

这项后续修复另通过 Rust 集成测试 `generated_industries_assemble_read_evaluate_and_audit_without_industry_code`，覆盖两个领域的装配、知识读取、判定及审计。没有修改信贷领域资产、运行服务或客户数据库。

本机无 Docker 命令，未实际构建 Docker 镜像；已验证对应前端、Rust 构建命令与资产打包路径。Docker 默认产品仍选择 credit，新增 core 目标用于不携带领域资产的基础交付。

新增实现身份仅写入技术元数据和新审计事件，不变更冻结场景/历史报告内容。已有连接器调用的版本选择语义保持不变；连接器版本锁定与旧实现自动重放不属于此次重构。

## 日志位置

本次本机日志保存在 `/tmp/af-architecture-*.log`，浏览器产物分别在 `/tmp/af-architecture-browser-baseline/`、`/tmp/af-architecture-browser-after/`。固定业务输出作为可重复回归基线保存在 `rust/tests/fixtures/architecture/`。日志与临时目录不随客户发布。
