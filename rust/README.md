# AF Rust 服务

AF 的后端实现位于此目录，使用 axum / rusqlite，统一提供工作台静态文件、REST、SSE、任务权限、场景版本、Pi 调度、证据与报告、审计导出。

产品介绍和逻辑架构见 [主 README](../README.md)，完整安装、容器、升级与备份见 [部署指南](../deploy/README.md)。

## 构建与运行

在仓库根目录执行：

```bash
corepack enable
corepack prepare pnpm@10.9.0 --activate
npm install -g @earendil-works/pi-coding-agent@1.5.0
pnpm install --frozen-lockfile
pnpm build
cargo build --manifest-path rust/Cargo.toml --release --locked

export AF_SESSION_SECRET="$(openssl rand -base64 48)"
./rust/target/release/af-server --config deploy/af.config.yaml
```

访问 http://127.0.0.1:8901，注册账号，在设置中登记模型服务和业务场景。默认模型名称仅为示例，需要配置实际可用的 Provider 和凭据。

当前只有真实 Pi 执行路径。旧的模拟引擎已移除，`AF_PI_MODE=simulated` 不再用于启动离线业务执行。测试可使用受控 Pi / 模型替身验证相同的工具与状态边界。

Pi 以 `pi --mode rpc` 子进程运行，通过 `rust/pi-extension/af-extension.cjs` 使用 AF 工具。修改扩展后需运行 `pnpm --filter @af/pi-extension build`。Pi 命令与扩展位置在 YAML 的 `pi.command`、`pi.extensionPath` 中指定。

AF 将服务端配置的模型写入 `<data-dir>/pi-agent/`，不修改用户原生 Pi 配置。源码启动需保留仓库结构；`apps/workbench/dist`、场景和领域包都是部署内容。

## 主要模块

| 模块 | 职责 |
| --- | --- |
| `api.rs` / `auth.rs` | REST、SSE、登录与任务级权限 |
| `scenario/` / `domain/` | 场景草稿、业务一致性检查、版本发布与领域包构建 |
| `real.rs` / `real/` / `dispatch.rs` | Pi 生命周期、专业委派、验收、依赖与恢复 |
| `task_contract.rs` / `candidate.rs` | 冻结标准、候选成果与内容完整性 |
| `calculation.rs` / `decision.rs` / `assurance.rs` | 规则计算、决策与证据检查 |
| `materials.rs` / `web.rs` | 上传、版本替换、公开检索与原文留存 |
| `delivery.rs` / `delivery_render.rs` / `report.rs` | 交付组装与报告渲染 |
| `snapshot.rs` / `delivery_view.rs` / `audit_view.rs` / `materials_view.rs` | 面向页面的数据投影、分页和按需详情 |
| `audit.rs` / `runtime.rs` | 审计导出、报告确认和任务生命周期 |
| `db.rs` / `store.rs` / `deletion.rs` | SQLite WAL、文件、版本、幂等与任务删除 |
| `settings.rs` / `config.rs` | 模型服务、运行设置和 YAML / 环境变量 |
| `bin/af-backup.rs` | SQLite 一致性备份与校验 |

## 测试

```bash
pnpm typecheck
pnpm build
cargo test --manifest-path rust/Cargo.toml --locked
```

Rust 测试覆盖结构化校验、权限、委派、递归依赖、证据与成果摘要、报告确认、审计和恢复。标为 ignored 的用例可能需要专门的环境或真实模型，不应视为默认通过。

`e2e/` 包含浏览器与接口回归。针对已有 8901 服务，以下新增用例拦截 API 并使用测试数据，不确认真实报告：

```bash
# 先安装浏览器测试依赖，并准备 Chrome / Chromium
npm --prefix rust/e2e install
export AF_PLAYWRIGHT_MODULE="$PWD/rust/e2e/node_modules/playwright-core"
export AF_CHROME=/path/to/chrome
export AF_BASE_URL=http://127.0.0.1:8901

node rust/e2e/audit_workspace_browser_check.mjs
node rust/e2e/delivery_workspace_browser_check.mjs
node rust/e2e/report_confirmation_browser_check.mjs
```

`e2e/run_all.sh` 会启动临时测试服务，用受控替身验证提示词和模型连接检查。已有服务环境不要直接执行它来测试真实业务数据。历史 [`TEST_REPORT.md`](./TEST_REPORT.md) 中的模拟引擎等描述属于当时版本，不代表当前实现。

自动化回归不替代真实模型、小样本业务验收和部署环境的权限、网络及恢复验证。
