# 可回溯、可治理、可观测、可审计：实施与验证记录

验证日期：2026-11-13。基于提交 `c68b13a` 实施，以下为当日历史验收记录；后续完整验收见 [2026-11-14 信用业务记录](../2026-11-14/credit-governance/README.md)。主工作台运行于本机 8901；浏览器使用 adam 账号，密码不写入测试代码或文档。

## 实施范围

| 用户需求 | 实现与验证 |
| --- | --- |
| 历史与执行时一致 | 每条 assistant 消息从首个 token 起使用固定 ID、时间、执行实例、顺序和递增 revision；先持久化再发布 SSE；多内容块分别聚合；实时与历史共用渲染器；移除 300 条消息/审计、100 条请求截断及跨消息思考合并。停止、异常退出、服务重启保留正文和思考并标记中断；迟到帧和旧快照不能覆盖已保存内容。 |
| 协作双视图 | 时序瀑布、按 Agent 分块、聚焦单 Agent、按执行代次保留记录。切换分块视图定位顶部筛选。 |
| 执行图履约详情 | 点击 Agent 查看任务冻结的 package 版本/摘要、职责指令、实际工具权限、知识/政策原文、Skill、成功读取记录、适用规则判定和未闭环事项。明确区分“绑定”“工具读取”“规则判定”，不把配置等同于合规。未提交执行图时也可查看主 Agent 约束。 |
| 来源与 package | 每个来源版本独立显示 A/B/C、原始快照摘要、冻结来源政策、知识/规则引用关系、结论证据与交付章节关联。不适用规则不用于推断来源关系；无引用关系明确标为缺口。 |
| 审计重设计 | 冻结规范版本、必检未覆盖、冲突/不可判定、待人工事项、决策/授权/异常链及原始时间线。越权工具尝试记录 tool.denied。导出增加消息、判定、工具、执行、请求、冻结有效配置与全部可读取的来源原始快照，修复原导出清单缺下载地址的问题。 |
| 材料 UI | 文档标题优先、域名作为辅助信息、卡片分组、长文本换行、自适应单列、键盘打开预览、Escape 关闭及焦点恢复。 |
| 快速行业装配 | 一份 intake 生成领域 package、角色 scenario、部署配置；字段缺口检查、来源与审核声明、指标/规则/章节映射、重放案例、禁止覆盖。食品冷链、工程验收两套生成实例验证通用装配。 |
| 用户验收 | adam 登录后检查历史、Agent 分块/聚焦、执行图详情、逐版本来源、审计导出与材料预览；桌面 1440×1000、手机 390×844 截图审阅。独立数据副本验证进行中刷新、完成后刷新与停止后刷新。 |

跨行业集成测试还发现并修复了一个漏检边界：绑定到交付章节的必检规则，在结论未提供输入时原先可能标为 `not_applicable`；现在返回 `not_evaluable`，缺材料不能被认作无需检查。通用报告中的“授信政策”硬编码也改为“领域政策”。

## 验证结果

| 验证 | 结果 |
| --- | --- |
| `pnpm typecheck` / `pnpm build` | 通过 |
| `cargo test --manifest-path rust/Cargo.toml` | 66 通过，0 失败 |
| 现有真实运行路径 E2E | prompt assembly / SSE 14 项通过；模型验证 5 项通过（受控模型接口） |
| `python3 scripts/test_domain_package.py` | 4 项通过：可重复构建、禁止覆盖、缺出处无文件写入、未审核规则/未声明指标/缺案例拒绝、两份输入契约 |
| `node rust/e2e/conversation_test.mjs` | 旧快照、缺失记录、完成 revision、同时间顺序、中断 revision 均通过 |
| 两行业 lint / replay / scenario validate | lint 无 error；每行业 3/3 重放通过；场景加载通过 |
| 跨行业实际工具路径 | 两场景装配 → 冻结角色/知识 → knowledge_read → 上传材料并定位证据 → finding_commit → 正常/异常/缺数判定 → snapshot 审计，全部通过；越权 delegate 被拒绝并留痕 |
| adam 现有任务浏览器检查 | 372 条历史消息刷新前后逐条 ID/显示内容一致；6 个 Agent 分块；250 个来源版本各有分类标记；82 个版本有实际引用映射，其他明确显示未关联 |
| 审计导出 | 261 个文件全部可下载，逐文件 SHA-256 校验通过，含 250 个来源快照 |
| 浏览器流式链路 | 中途刷新、多块消息固定身份、完成后刷新、停止后刷新均通过；实际 AF 数据库/SSE/HTTP/UI，Pi 输出由受控 fixture 驱动 |
| 页面与交互 | 五个 tab 在手机宽度下无页面横向溢出；材料预览键盘开关及焦点恢复、移动导航开关通过；浏览器 pageerror 为 0 |

原始机器结果：[页面检查](browser-results.json)、[流式链路](stream-results.json)。

## 页面截图

- [历史对话](01-chat-desktop.png)、[Agent 分块](02-agents-desktop.png)、[聚焦单 Agent](08-agent-focus.png)
- [执行图](03-graph-desktop.png)、[领域约束与履约详情](09-agent-governance.png)
- [逐版本来源与 package 映射](04-evidence-desktop.png)、[领域审计](05-audit-desktop.png)
- [材料桌面](06-materials-desktop.png)、[材料手机](07-materials-mobile.png)、[材料预览](10-material-preview.png)
- [执行完成后的持久化回放](11-live-replay.png)

截图已实际打开审阅，不仅检查元素是否存在。

## 复现

在仓库根目录运行：

```sh
pnpm typecheck
pnpm build
cargo test --manifest-path rust/Cargo.toml
python3 scripts/test_domain_package.py
node rust/e2e/conversation_test.mjs
AF_REAL_PROMPT_PORT=8954 AF_MODEL_VERIFY_PORT=8955 ./rust/e2e/run_all.sh
./rust/target/debug/af-server --domain-lint=food-cold-chain
./rust/target/debug/af-server --domain-replay=food-cold-chain
./rust/target/debug/af-server --domain-lint=construction-acceptance
./rust/target/debug/af-server --domain-replay=construction-acceptance
```

浏览器脚本需要 Playwright Core 和本机 Chrome；通过 `AF_PLAYWRIGHT_MODULE` 指向模块或安装 rust/e2e 的依赖，通过 `AF_CHROME` 指向浏览器。`AF_TEST_PASSWORD` 从环境注入；`AF_TEST_USER` 默认 adam。

```sh
# 现有任务 UI 检查：包含一次有审计记录的审计包导出
node rust/e2e/governance_browser_check.mjs

# 流式验证：先生成隔离副本，输出目录即 AF_STREAM_DIR
python3 rust/e2e/prepare_durable_browser.py --source-db var-rust/db/af.sqlite --port 8956
# 在独立终端启动输出目录的 af.yaml
./rust/target/debug/af-server --config "$AF_STREAM_DIR/af.yaml"
# AF_STREAM_DIR、AF_TEST_PASSWORD、AF_CHROME 等须已导出到环境
AF_BASE_URL=http://127.0.0.1:8956 node rust/e2e/durable_browser_check.mjs
```

隔离脚本仅复制 SQLite，并在副本中停止旧任务；新增任务只使用受控 Pi。它不复制旧材料 blob，故旧任务来源下载验证在主工作台进行。测试结束关闭隔离服务与其 fixture 子进程。

## 验证边界

- 旧版本执行时从未持久化的临时内容，无法凭空恢复。已存历史可稳定回放；新执行从首个可见 token 起持久化。这里没有宣称能够重建已经丢失的数据。
- 本次没有重新生成 adam 原业务任务的报告，也没有重写原历史结论。原任务中缺失的 package 引用关系如实显示为缺口，不事后伪造关联或重新判定旧结果。
- 两个新行业使用合成委托条件，规则均为 B/pending；每个包的 2 条 lint warning 是预期待确认提示。验证证明通用框架可以装配、读取、执行规则和留痕，不代表真实行业政策已经获批。生产材料仍需按[构建规范](../../domain-package-generation-spec.md)审核。
- 浏览器流式测试使用受控 Pi，验证传输和持久化确定性；没有将它表述为新行业大模型自主完成完整业务报告的质量测试。现有光伏任务用于真实历史与页面验证。
- 本次列出的检查全部通过，不能据此保证所有未来输入、模型行为或浏览器组合绝无缺陷。
