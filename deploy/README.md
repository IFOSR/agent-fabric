# AF 部署说明（首版）

首版是**单 AF 进程 + 单 SQLite 写连接 + 持久化文件卷 + 隔离 Pi 容器**。
不引入 Redis、消息队列或独立调度服务。本文给出一台专用 Linux 主机的落地方式。

## 1. 组成与端口

| 组件 | 端口 | 说明 |
|---|---|---|
| AF 公共入口 | 8901 | 工作页、REST、SSE；只暴露给办公网/入口代理 |
| AF 内部工具 API | 8902 | 仅 AF 与 Pi 容器可达；执行凭据鉴权 |
| Pi worker | 无 | 每个执行一个容器，stdin/stdout JSONL RPC |

`deploy/af.config.yaml` 是项目配置：身份、任务访问默认授权、角色工具白名单、限流/额度、
场景目录、模型 profile、Pi 版本与运行时后端。生产必须改：

- `auth.sessionSecret`：通过环境变量 `AF_SESSION_SECRET` 注入，不使用默认值。
- `auth.allowDevLogin`：接入真实办公入口后关闭；身份由入口签名或票据交换后签发会话。
- `users` / `policies.defaultTaskAccess`：按项目角色配置。
- `pi.mode`：`simulated` 用于演示/回归，`real` 用于真实模型。

SQLite 位于 `$AF_DATA_DIR/db/af.sqlite`，同一目录下是 `blobs/`、`tasks/`、`sessions/`、`runs/`。
数据卷必须是本地文件系统或单机块存储，**不要放在 NFS 等共享网络文件系统**，也不允许多个
AF 实例共同写入。

## 2. 本地运行

### 2.1 真实模型（业务验收默认方式）

```bash
pnpm install
pnpm build
pnpm dev:server                # 端口 8901 / 8902，读取 deploy/af.config.yaml
pnpm dev:workbench             # 可选：Vite 5173，代理 /api → 8901
```

`deploy/af.config.yaml` 当前为 `pi.mode: real`，主场景为
`scenarios/bank-credit-research`（单人信贷研究），`model.profiles.bank-default` 指向
`code-cli/gpt-6-astra`。该 provider/model 必须已在运行 AF 的 Pi 安装中配置凭据；
换模型只改 profile，不修改场景目录。

真实模式还需要：

- AF 服务主机能访问公网（`af.web_search` / `af.web_fetch` 由 AF 代理，Pi worker 不需要公网）；
- `web.*` 检索/抓取预算符合项目要求（默认每执行 15 次检索/10 次抓取）；
- 如需内网 API，后续以受控工具代理接入，当前版本未实现。

### 2.2 确定性回放（仅测试/离线演示）

```bash
pnpm demo:legacy               # 旧审批链路（var-demo/），只用于治理/链路回归
pnpm test                      # 20 个单元 + HTTP/JSONL 端到端 + 网页抽取测试
```

fake-pi 走同一条 JSONL RPC 边界、同一套 AF 工具/审批/审计，但**不产生真实模型决策**；
它只用于回归链路与治理，不能作为“Agent 逻辑真实可用”的验收证据。

`var/` 是真实模式默认数据目录；`pnpm demo:legacy` 使用 `var-demo/`，默认结束后保留。

## 2.3 切换垂类场景

```bash
pnpm scenario:new -- --id=bank-guarantee --name="银行保函审查"
pnpm scenario:validate -- --scenario=scenarios/bank-guarantee
# 编辑 deploy/af.config.yaml 的 scenario.dir、policies.roleTools
# 重启 AF
```

完整步骤、模板字段、角色工具交集和常见错误见
[场景接入指南](../docs/scenario-onboarding.md)；投标示例见
[scenarios/tender-bid](../scenarios/tender-bid/README.md)。
已有任务使用创建时的场景快照，切换只影响新任务。

## 3. 真实 Pi 模式

1. 确认服务端安装固定版本的 Pi（首版契约以 `@earendil-works/pi-coding-agent@1.5.0` 验证）：

   ```bash
   npm i -g @earendil-works/pi-coding-agent@1.5.0
   pi --version
   ```

2. 构建 AF 扩展：

   ```bash
   pnpm --filter @af/pi-extension build   # dist/index.js，已内联 typebox
   ```

3. 配置模型 profile（`model.profiles.<scenario.modelProfile>`）并让 Pi 能取到凭据。
   本机模式继承 AF 进程环境；容器模式只转发 `pi.passthroughEnv` 中列出的变量名，
   凭据仍由部署环境注入，不写入场景目录或镜像。

4. 设置 `pi.mode: real`，重启 AF。每个执行会以如下受控参数启动：

   ```text
   pi --mode rpc --no-extensions -e <AF extension>
      --no-skills --skill <scenario skill> ... --no-context-files
      --no-prompt-templates --no-mcp --no-builtin-tools --no-approve
      --tools af_plan,af_delegate,... --session-dir <session dir>
      --append-system-prompt <snapshot system prompt>
      --provider <provider> --model <model>
   ```

   扩展只注册 AF 工具；`tool_call` 钩子会阻断任何非 `af_*` 工具。模型侧看到的工具列表
   同时受服务端角色许可、场景声明和本次委派范围三重约束。

5. 模型用量：AF 从 Pi 的 message usage 事件计量 token/调用次数并执行上限；
   当前版本**没有**内置供应商流式代理，因此金额硬上限取决于供应商是否返回 usage。
   如果项目要求严格费用封顶，应在 AF 前增加模型出口代理（设计见技术方案第 11.3 节），
   这部分尚未实现，属于首版已知边界。

## 4. Docker 运行时

```bash
pnpm install
pnpm --filter @af/pi-extension build
docker build -f deploy/Dockerfile.pi -t af-pi:1.5.0 .
export AF_DATA_DIR=/opt/af/var
export AF_SESSION_SECRET="$(openssl rand -base64 48)"
mkdir -p "$AF_DATA_DIR" && chown -R 1000:1000 "$AF_DATA_DIR"
docker compose -f deploy/docker-compose.yaml up -d --build
```

注意事项：

- AF 通过宿主 Docker daemon 启动 worker。挂载 `/var/run/docker.sock` 等价于给 AF 宿主 root
  能力，首版只在**专用执行主机**上这样做；不要把 AF 容器暴露给不可信租户。
- 数据目录必须以**相同绝对路径** bind mount 进 AF 容器，worker 容器才能挂载同一路径下的
  执行目录与材料。compose 已按这个约束写好。
- worker 通过 compose 网络内的服务名 `af` 访问内部工具 API（`AF_RUNTIME_AF_HOST=af`）。
  若不用 compose，需要让 worker 能解析到 AF 的内部主机名，并把 `AF_INTERNAL_PORT` 暴露到该网络。
- worker 容器：非 root（uid 1000）、只读根文件系统、`no-new-privileges`、无 Docker socket、
  无宿主网络、CPU/内存/PID 限制；只挂载本次执行的 `input`（只读）、`work`、`output`、
  `session` 和只读场景快照。
- 每个 worker 出厂即关闭动态扩展发现和内置工具；镜像内固定 Pi 与 AF 扩展版本。
- 当前只实现 Docker 与本地进程两种后端；K8s 不是首版交付项。

## 5. 反向代理与 SSE

- 只代理 8901；8902 仅在服务网内可达，不放进公网入口。
- SSE 必须关闭响应缓冲：Nginx 使用 `proxy_buffering off; proxy_cache off;`，
  并设置 `proxy_read_timeout` ≥ 300s。
- 文件下载同样走 8901，权限由 AF 校验，不要直接暴露数据目录。
- 建议在入口层启用 TLS、请求体上限、基础 WAF 与访问日志；AF 自己记录业务审计。

## 6. 备份与恢复演练

```bash
pnpm backup -- --data-dir=var --out=backups/af-$(date +%Y%m%d-%H%M)
pnpm verify-backup -- --backup=backups/af-20260101-1200
```

`backup` 使用 SQLite Online Backup API 生成一致性快照，并复制不可变 blob、任务快照/归档、
Pi 会话与运行目录；输出 manifest（含数据库 SHA-256、文件统计、blob 数量）。
`verify-backup` 在独立目录执行 `integrity_check`、`foreign_key_check`、逐 blob 摘要校验和
报告/归档可读性检查，用于恢复演练。

恢复步骤：

1. 停止 AF（避免继续写入）。
2. 将备份目录内容还原到新的数据目录（保留 `af.sqlite`、`blobs/`、`tasks/`、`sessions/`、`runs/`）。
3. 以 `AF_DATA_DIR=<新目录>` 启动 AF。
4. 打开历史任务，确认报告版本、finding → evidence → 材料版本、审批与归档记录可读。
5. 执行 `pnpm verify-backup` 对还原目录再核一次。

首版**不做**跨 AF 重启的透明执行续接：启动扫描会把未受当前进程控制的执行标为 `UNKNOWN`，
相关任务标记 `NEEDS_ATTENTION`，由授权用户恢复（新 Execution 关联旧执行），不会复用旧 Pi 对话 id。

## 7. 保留、审计与运维

- 审计事件只追加：`audit_events` 上装有拒绝 UPDATE/DELETE 的触发器，业务 API 只暴露追加接口。
  主机管理员仍可修改数据库文件，因此信任边界是应用控制 + 主机权限。
- 保留期由 `policies.retentionDays` 配置，清理必须走离线维护流程（停止服务、备份、核对
  关联保留策略、临时解除触发器、记录清理清单、恢复触发器）。首版未提供在线清理接口。
- 观测：`GET /api/health` 返回任务/执行数量与写队列积压；日志为 JSON 到 stderr，含
  taskId/executionId/recordId，默认不写敏感正文。建议采集：执行/容器数、等待/过期卡片、
  授权拒绝、审计写失败、容器回收失败、RPC 解析错误、工具与模型耗时。
- 写事务串行执行。SQLITE_BUSY 会以有限退避重试完整幂等命令；耗尽后返回可重试错误，
  不静默丢事件。若未来需要多 AF 实例写入，再单独迁移到 Postgres。

## 8. 首版部署检查清单

- [ ] 修改 `AF_SESSION_SECRET`，关闭 dev login，接入真实身份来源
- [ ] 固定 Pi 版本与 `af-pi` 镜像 digest，记录到发布清单
- [ ] 校验场景目录 `/scenarios/bank-credit-research` 快照 digest、角色与工具白名单
- [ ] 确认 AF 主机公网出口可用，检索/抓取预算与 SSRF 策略符合项目要求
- [ ] 确认内部 API 只对 worker 网段可达
- [ ] 设置模型 profile、凭据与额度；明确是否具备金额硬上限
- [ ] 配置 TLS、SSE 关闭缓冲、下载权限
- [ ] 跑一次 `pnpm test` 与真实模型小样本任务作为回归
- [ ] 执行一次备份 + `verify-backup` 恢复演练
- [ ] 记录审计保留期与清理责任人
