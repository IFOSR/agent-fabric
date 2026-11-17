# v4 第一阶段实施与验收记录

日期：2026-11-17。结论：**第一阶段验收通过，限定于构建与架构边界范围**。

对应 [实施方案](../../../agent-module-delivery-and-acceptance-plan-v4.md) 第10节第一阶段；实现边界、迁移清单和操作入口见 [架构说明](../../../agent-module-phase-one-architecture.md)。

## 交付与判定

| 第一阶段完成标准 | 实施结果 | 验收证据 |
| --- | --- | --- |
| 已发现冲突在构建阶段展示并处理 | 问题台账包含 ID、差异、来源、资产、影响模块及处置依据；原件准入版本、评分边界、正式额度授权共3类问题登记并排除 | `build-report.json` 的 plan.issues；浏览器问题详情 |
| 未解决条目不进入有效规则集 | open 问题阻止构建；缺处置原因、未确认规则、公式冲突、悬空依赖拒绝启用；未通过的候选不替换合格版本 | Rust 构建测试、服务测试、`browser/acceptance.json` |
| 排除后依赖、模板和标准一致 | 有效范围仅保留 liquidity 模块、1条公式、1条知识、1条标准和1个模板片段；score/limit退出有效集合；244项省略资产保留原定义 | `build-report.json`、`service-acceptance.json` |
| 合格版本可追溯保留模块的规则和标准 | 模块显式引用知识、公式和标准，冻结包版本、源摘要、有效摘要和 revision；旧 revision 不被覆盖 | 服务版本隔离测试；构建记录中的 source/effective digest |
| 业务定义唯一归属，核心通过通用接口读取 | 新范围通过 package.build 接入；规则仍引用原公式文件；标准在包内唯一定义；角色与模板由构建契约提供；大段信用报告指令已移至包资产 | `domain/build.rs`、包资产、非信贷隔离测试、迁移清单 |

本阶段保留的流动比率规则未改写公式、阈值或适用条件。原信用案例资料和历史报告保留。原有历史场景的完整解耦清单已列出，不能将清单中的后续工作视为已经迁移。

## 自动检查

| 检查 | 结果 |
| --- | --- |
| `cargo test --manifest-path rust/Cargo.toml --bin af-server --no-fail-fast` | **225 passed / 0 failed / 6 ignored**；忽略项为原有测试，未用于宣称本次通过 |
| `af-server --domain-lint=credit-build-validation` | 通过，0 errors / 1 warning；组合4个包，生效知识1条、规则1条 |
| `pnpm --filter @af/workbench exec tsc --noEmit` | 通过，无诊断 |
| `pnpm --filter @af/workbench build` | 通过 |
| `git diff --check` | 通过 |

新增8项测试（6项通用构建测试、2项服务集成测试），覆盖：

- 原始定义保留、有效规则与原公式逐字段一致、范围闭合。
- open 问题、无原因排除、pending 规则拒绝构建。
- 共享问题资产排除、模块下游联动、循环依赖拒绝。
- 知识、计算、标准和模板引用缺失或不一致拒绝构建。
- 同适用范围冲突公式展示双方定义与来源。
- 非信贷定义复用通用编译器；真实冷链包不继承信用指令、规则和知识。
- 纯检查/问答构建可以保留模块标准而不包含报告章节和模板；文档能力缺模板则拒绝构建。这是构建层能力，不代表运行完成路径已实现。
- 预检不切换版本，明确应用后创建新 revision；旧 revision仍可读取。
- 修改有效公式、标准、模板或提示词被门禁拦截；旧关键词生成器不能改写新构建契约。
- 错误候选的预检和直接同步均失败，合格版本保持有效。

全量回归中有一项旧插件测试只修改了章节却未更新模板，原校验把矛盾降级为提示。已补全测试输入的匹配模板，保留新的强校验，没有为通过测试降低门禁。

`SECTION_WITHOUT_BINDING` 是现有检查器的提示：实验模块未声明自动匹配 finding 的前缀。模块与标准及模板 key 已一致；本阶段不验收自动报告组装，后续结果绑定使用第二、三阶段的模块版本契约。没有把该提示改成静默忽略。

Rust 构建仍有仓库现存的 unused/dead-code 警告，不影响本轮通过；没有进行无关清理。

## 浏览器验收

使用独立临时数据库、候选包副本和 `127.0.0.1:18917` 服务；通过本地账户注册进入工作台，真实 HTTP 请求和页面操作，没有拦截返回或直接注入数据库。

脚本：[phase_one_build_browser_check.mjs](../../../../rust/e2e/phase_one_build_browser_check.mjs)。

1. 在领域资产页看到冻结的实验范围、有效模块及3类排除问题。
2. 在隔离候选包把问题改成 open，点击构建预检；页面显示问题与原始出处，不出现启用按钮，当前 revision 不变。
3. 恢复已授权排除并提高候选构建版本，重新预检；显示可审阅草稿，当前 revision 仍不变。
4. 点击“启用已预检版本”，确认新 revision生效，规则/标准/模板没有恢复被排除内容。
5. 无管理权限账户请求构建接口，返回403。
6. 验证表单标签、Tab到达预检按钮、折叠问题详情、桌面与390px窄屏；页面无横向整体溢出、无 JavaScript pageerror。宽表在容器内滚动。

截图与结果：

- [失败候选与问题展示](browser/blocked-build.png)
- [通过预检的草稿](browser/reviewable-build.png)
- [新版本启用](browser/active-build.png)
- [窄屏问题详情](browser/mobile-build.png)
- [浏览器断言结果](browser/acceptance.json)

## 复现

```sh
cargo test --manifest-path rust/Cargo.toml --bin af-server --no-fail-fast
cargo run --manifest-path rust/Cargo.toml --bin af-server -- --domain-lint=credit-build-validation
pnpm --filter @af/workbench exec tsc --noEmit
pnpm --filter @af/workbench build
```

服务测试可用 `AF_PHASE1_EVIDENCE=/tmp/phase-one.json` 导出完整测试构建证据。测试自动使用隔离数据目录。

浏览器复现：构建并启动独立服务，配置 `scenario.dir` 为 `scenarios/credit-build-validation`，启用本地测试注册；另配置开发登录用户 `build-viewer`、权限为空。复制 `packages/credit-build-validation` 至隔离候选目录，设置 `AF_BUILD_CANDIDATE`、`AF_BASE_URL`、`AF_PLAYWRIGHT_MODULE`、`AF_CHROME` 后运行上述脚本。脚本会改写该候选副本中的问题状态并在退出时恢复，不能指向正式包目录。

机器证据：

- [原始测试输出](rust-tests.txt)
- [领域包校验](domain-lint.txt)
- [工作台构建](workbench-build.txt) / [类型检查](typecheck.txt)
- [完整构建依据与省略原始资产](build-report.json)
- [服务校验、实际有效公式、标准及模板](service-acceptance.json)

## 验收边界

没有进行第二至四阶段的业务执行验收，没有调用真实模型从零生成报告，也没有宣称信用规则已达到生产完备性。能力目录中的问答、计算、材料检查与文档只是本阶段冻结的构建定义；实际按目标选择完成路径、强制逐项审核、不可原地改写已接受结果和多形式交付仍须后续实现。

本轮未切换日常工作区的运行配置，未修改历史报告；验收服务完成后停止。已有工作区未提交修改保留。本阶段通过意味着：可以围绕一份清晰、可追溯、已隔离已知问题的有效构建依据，继续实施下一阶段。
