# 部署与运维

AF 当前采用**单 Rust 服务 + SQLite WAL + 本地文件存储 + Pi 子进程**。工作台、REST、SSE、下载和内部工具接口共用 8901 端口。Pi 直接访问模型服务，通过 AF 工具获取材料、检索来源和提交成果，不单独监听端口。

## 1. 源码安装

准备 Node.js 22（最低 20）、pnpm 10.9.0、稳定版 Rust / Cargo 和 C/C++ 编译工具。Debian / Ubuntu 编译 Rust 服务还需 `build-essential pkg-config libssl-dev`。Pi CLI 使用已验证的固定版本。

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

访问 http://127.0.0.1:8901。无需运行独立 Vite 开发服务器。首次启动会从 `scenario.dir` 指定的目录导入示例场景，后续业务版本保存在数据目录内，通过工作台管理。

`AF_SESSION_SECRET` 应写入受控服务环境或密钥管理系统，后续重启复用。重新生成密钥会使现有登录会话失效。

### 模型与业务初始化

1. 注册本地账号并登录。
2. 在「设置 → 服务与模型」登记 Provider、Base URL、API 类型、凭据和可用模型，检查模型连接。
3. 在「设置 → 业务场景」选择模型，核对角色职责、工具权限、领域知识与交付要求。
4. 修改校验发现的口径冲突或缺项，再次检测，通过后保存业务场景版本。
5. 创建任务并提供实际需求与材料，用小规模案例验证专业成果、证据、验收和报告复核。

AF 使用自己的 `<data-dir>/pi-agent/` 存放生成的模型配置；不要求先修改用户原生 Pi 配置。配置文件中的 `code-cli/gpt-6-astra` 只是示例，不代表凭据或该模型自动可用。

公开检索需要 AF 能访问来源网站；模型调用需要 Pi 能访问 Provider。搜索可复用已登记的 DeepSeek 凭据，也可通过 `DEEPSEEK_API_KEY` 单独提供；网络失败或来源不足应保留缺口，不能当作已取到原文。

## 2. Docker Compose

镜像内包括 Node.js、固定版本 Pi、Rust 服务、工作台、场景与领域包。Pi 与 AF 在同一容器中，以 UID 10001 的本地进程运行，**不是每个 Agent 一个隔离容器**，也不需要 Docker socket。

在仓库根目录执行：

```bash
cp deploy/.env.example deploy/.env
# 编辑 deploy/.env：设置数据目录，并将 AF_SESSION_SECRET 替换为
# openssl rand -base64 48 生成的随机值；后续升级保留此文件。

# Linux 示例：持久化目录需允许容器用户写入
sudo mkdir -p /opt/af/var
sudo chown 10001:10001 /opt/af/var

docker compose --env-file deploy/.env -f deploy/docker-compose.yaml config --quiet
docker compose --env-file deploy/.env -f deploy/docker-compose.yaml up -d --build
curl --fail http://127.0.0.1:8901/api/health
```

如果修改 `AF_DATA_DIR`，需同步创建该目录并设置写权限。Compose 把该主机目录挂载到容器内相同的绝对路径；数据必须保留在挂载卷中。

常用维护命令：

```bash
docker compose --env-file deploy/.env -f deploy/docker-compose.yaml logs --tail=100 af
docker compose --env-file deploy/.env -f deploy/docker-compose.yaml ps
# 完成备份、拉取代码后，在原端口重建并替换原容器
docker compose --env-file deploy/.env -f deploy/docker-compose.yaml up -d --build
```

需要自定义服务参数时，可在 Compose 的 `volumes` 增加配置文件只读挂载：

```yaml
- ./af.config.yaml:/app/deploy/af.config.yaml:ro
```

该相对路径以 `deploy/docker-compose.yaml` 所在目录为基准。配置中保持 `runtime.backend: local`；容器监听地址由镜像的 `AF_HTTP_HOST=0.0.0.0` 设置，主机默认只映射 `127.0.0.1:8901`。

**构建验证范围：**镜像定义提供了部署路径；是否能完成镜像构建、模型连通与真实案例验收，应在目标 Docker 主机验证。安装命令不等于生产环境已验收。

## 3. 配置与持久化

| 参数 | 用途 |
| --- | --- |
| `AF_CONFIG` | 配置文件路径 |
| `AF_DATA_DIR` | SQLite、材料、快照、会话和成果的持久化根目录 |
| `AF_HTTP_HOST` / `AF_HTTP_PORT` | 服务监听地址与端口 |
| `AF_SESSION_SECRET` | 会话签名密钥 |
| `AF_SCENARIO_DIR` | 初始导入的业务场景目录 |
| `pi.command` / `pi.extensionPath`（YAML） | Pi CLI 和 AF 工具扩展路径 |
| `AF_CHROME` | PDF 导出使用的浏览器可执行文件 |

```text
<data-dir>/
  db/af.sqlite           任务、权限、版本关系、业务决定与审计
  blobs/sha256/          按内容摘要保存的材料和文件
  tasks/                 任务快照、执行会话与审计导出
  scenario/              工作区业务场景资产（按实际保存情况生成）
  pi-agent/              AF 生成的 Pi 模型与上下文压缩设置
```

数据目录可能包含业务原件、个人信息和模型凭据，应按企业数据要求控制访问并保护备份。SQLite 不应放在 NFS 等共享网络文件系统上；一个数据目录只允许一个 AF 服务写入。当前架构不支持把多个实例直接挂到同一数据目录实现高可用。

### PDF 导出

Markdown 下载不需要浏览器。PDF 导出需要安装 Chrome / Chromium，并在服务环境设置 `AF_CHROME`。例如 Linux 安装 Chromium 后使用 `/usr/bin/chromium`。

默认容器镜像不包含浏览器；需要 PDF 时应扩展镜像安装浏览器、相应系统依赖与中文字体，并设置 `AF_CHROME`。为报告预览和导出准备中文字体，避免中文缺字。

## 4. 企业入口与网络

- 替换默认会话密钥。在服务配置中设置 `auth.allowDevLogin: false`，关闭通过演示身份直接登录；本地账号注册/密码登录是独立入口，该开关不会关闭它们。
- 当前内置本地账号和任务级授权。SSO、组织目录、注册管控等应由企业入口或集成改造提供，不能把演示配置当作企业身份体系。
- 入口只转发业务 UI / API；阻止外部访问 `/internal/`。工具调用另有执行令牌和本地访问校验。
- TLS、访问日志、网络出口和备份权限由部署环境管理。模型凭据不写入镜像或业务场景包。
- SSE 需关闭缓冲和缓存，并保留长连接；上传体积应与 `materials.maxFileBytes` 保持一致。

Nginx 的最小转发示意（放入已配置 TLS 与身份访问控制的 `server` 中）：

```nginx
location ^~ /internal/ {
    return 403;
}

location / {
    proxy_pass http://127.0.0.1:8901;
    proxy_http_version 1.1;
    proxy_set_header Host $http_host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_buffering off;
    proxy_cache off;
    proxy_read_timeout 600s;
    client_max_body_size 128m;
}
```

Pi 本地进程不构成独立安全沙箱。若业务需要强隔离或多租户执行环境，应另行设计进程/容器隔离与权限体系。

## 5. 备份、恢复与升级

### 创建备份

```bash
cargo run --manifest-path rust/Cargo.toml --bin af-backup -- backup \
  --data-dir var-rust --out backups/af-before-upgrade
cargo run --manifest-path rust/Cargo.toml --bin af-backup -- verify \
  --backup backups/af-before-upgrade
```

工具通过 SQLite Online Backup API 获取数据库快照，复制 blob、任务和相关会话目录，生成 `manifest.json`；`verify` 检查数据库完整性、外键和引用文件。为确保数据库与所有业务文件处于同一维护窗口，完整恢复点应在停止业务写入后制作。

Compose 镜像也包含 `af-backup`。可以在停止 `af` 服务后，用同一挂载卷启动一次性维护容器执行备份，无需启动新监听端口。备份输出需位于持久化挂载目录，复制到独立备份存储前再核验。

此外应安全保存 `deploy/.env`、自定义服务配置、业务场景源目录及其他外部依赖。`af-backup` 不复制整个工作目录，也不将 `pi-agent/` 作为完整目录备份；模型配置可由数据库中的服务设置重新生成。未托管到数据库的外部凭据需要单独备份。

### 恢复

1. 停止原服务，保留原数据目录副本。
2. 将备份根目录中的 `af.sqlite` 放回目标数据目录的 **`db/af.sqlite`**，不要放在数据根目录。
3. 将备份里的 `blobs/`、`tasks/`、`sessions/`、`runs/` 按原层级恢复；对数据目录中未纳入该工具的资产另行恢复。
4. 恢复原服务配置、密钥与目录权限，在原端口启动一个 AF 实例。
5. 核对历史报告、材料版本、场景版本与审计记录，再开放业务写入。

### 升级

先在维护窗口备份，拉取代码并构建新服务与前端。停止旧进程后，以原目录、原密钥和 8901 端口启动。不要同时让两个服务写同一目录。

执行恢复依赖已持久化的会话和检查点。服务重启后旧 Pi 进程不会被当作仍在运行；系统会按状态恢复或显示需要处理的问题。不要把重启视为正在执行的模型调用无中断续跑。

## 6. 验证与运维

- `GET /api/health`：基础存活检查；不能代替模型连通、场景可执行和业务结果验收。
- `pnpm typecheck`、`pnpm build`、`cargo test --manifest-path rust/Cargo.toml --locked`：静态与自动化回归。
- 浏览器脚本见 `rust/e2e/`。部分脚本启动临时服务；在已有服务上回归时优先使用请求被拦截的浏览器用例，避免修改真实任务。
- `rust/e2e/run_all.sh` 使用受控 Pi / 模型替身验证真实执行路径，会启动独立测试端口；它不是已移除的模拟引擎，也不能代替真实模型验收。
- 应用审计事件只追加。主机管理员仍能直接修改文件，摘要与数据库触发器不构成外部防篡改存证。永久删除任务会删除相关业务数据和审计，应由授权人员谨慎执行，按企业要求提前导出、备份或约束该入口。

当前部署范围是单实例业务工作台。多机调度、外部不可变审计存储、灾备切换与严格费用控制需要按企业运行环境继续集成。
