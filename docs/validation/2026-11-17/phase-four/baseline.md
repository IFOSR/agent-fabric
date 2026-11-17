# 第四阶段验收基线（候选）

记录时间：2026-11-17。代码尚未提交，因此这是**候选基线**，不是已冻结的发布版本。

## 代码

- Git HEAD：`f3594a9b6140e0c6fd6f195eef63300f7da5aafc`
- 工作区未提交文件：119 个（`git status --short | wc -l`）
- 关键文件 SHA-256：[SHA256SUMS.txt](SHA256SUMS.txt)
- 原始 HEAD 记录：[git-head.txt](git-head.txt)

本阶段修改的核心文件包括：

- `rust/src/real.rs`：claim 占位符在模块发布前解析；文档必须包含模块标准指标的已核验数值；保留内容覆盖与失效复验。
- `rust/src/report.rs`：claim 文本解析；通用单位显示（`celsius` → `°C`，未知英文单位保留空格）。
- `rust/src/domain/build.rs`：构建收窄模块范围时保留原有章节的 finding/表格绑定。
- `rust/src/runtime.rs`：确认交付重查完整完成门禁；模块化任务停用旧报告确认。
- `rust/src/materials.rs`：同源材料新版本传播到 evidence/finding/result/delivery 失效。
- `packages/food-cold-chain/build.yaml`：非信贷案例的最小构建契约（assessment 模块）。
- `packages/food-cold-chain/package.yaml`：声明上述构建契约。
- 测试：`rust/src/real.rs`、`rust/src/report.rs`、`rust/src/scenario/service.rs` 的相关回归。

## 领域版本

| 领域 | 场景 | revision | 有效构建摘要 | 保留模块 |
|---|---|---|---|---|
| 信贷（限定） | `credit-build-validation@1.0.0` | `rev_39ec1cecf93aebda` | `sha256:dc2fe1986a7f99a196719a8e35fb5aaf99ae7ea449cc1c2831e740a471485870` | `liquidity`（STD-LIQUIDITY） |
| 非信贷（冷链） | `food-cold-chain@0.2.0` | `rev_42286f110be052da` | `sha256:0f13ffee95dab4cb3c05b94ea75f63d30715f44cbb2bf08645989c3e7700a241` | `assessment`（OB-FOOD-COLD-CHAIN） |

信贷限定案例保留构建排除：`score`、`limit` 均由 `EXP-ADMISSION-VERSION` 排除，不启用完整评分、准入或正式额度。冷链案例仅启用单趟运输温度验收，不扩展到食品质量全项或监管放行。

## 模型与运行配置

- Provider：`deepseek`
- 模型：`deepseek-flash`，contextWindow 128000，maxTokens 8192
- 模型验证：沿用本机已登记的 `VERIFIED` 记录（2026-11-13）
- 运行方式：真实 `pi --mode rpc` + 真实模型，不是 simulated
- 场景配置副本：[credit.af.yaml](env/credit.af.yaml)、[food.af.yaml](env/food.af.yaml)
- 领域快照：[credit-domain.json](env/credit-domain.json)、[food-domain.json](env/food-domain.json)
- 脱敏模型摘要：[model-summary.json](env/model-summary.json)

## 隔离环境

| 用途 | 数据目录 | 端口 | 测试账户 |
|---|---|---|---|
| 信贷限定案例 | `/tmp/af-phase4-credit` | 18930 | `phase4credit` |
| 非信贷冷链案例 | `/tmp/af-phase4-food` | 18931 | `phase4food` |

两个目录均为独立 SQLite、独立材料/快照目录；未写入正式 `var-rust` 任务，也未预填已验收业务结果。测试账户仅存在于各自数据目录。

## 回归基线

- 常规 Rust：**294 passed / 0 failed / 8 ignored**（[rust-tests.txt](rust-tests.txt)）
- 第三阶段复核反例：**10/10**（[edge/phase-three-review.txt](edge/phase-three-review.txt)）
- 第三阶段启动前核对：**3/3**（[edge/phase-three-entry.txt](edge/phase-three-entry.txt)）
- 定向边界测试：**20/20**（[edge/targeted-tests.txt](edge/targeted-tests.txt)）
- 第二阶段浏览器验收：通过（[env/phase-two-server.log](env/phase-two-server.log)）
- 第三阶段浏览器验收：通过（[env/phase-three-server.log](env/phase-three-server.log)）
- `tsc --noEmit`、workbench build、扩展 `tsc`、两个领域 lint、`git diff --check`：通过

## 尚未固定的事项

- 代码未提交、未打 tag；正式基线应在提交后重跑本文件列出的命令并更新 HEAD。
- 本轮仅覆盖信贷限定案例 + 冷链案例；未覆盖全部领域包。
- 合成材料用于隔离验收，不构成真实企业披露或法律/行业合规结论。
