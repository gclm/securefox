# PLAN-002 密码健康审计下沉服务端并接入扩展

| 项 | 值 |
|---|---|
| 状态 | 已完成（T01–T07 全部通过验收点） |
| 版本 | v0.1 |
| 日期 | 2026-12-15 |
| 上游依据 | SPEC-SECUREFOX-001 v0.6（FR-24 会话复用）· 决策 `2026-12-15-audit-k-anonymity-default-on.md` |
| 变更摘要 | 首版：audit 逻辑从 CLI 下沉到 `core`，新增 `GET /api/audit`，CLI 改调 API，扩展新增「密码健康」页 |

## 1. 目标与范围

### 1.1 目标

扩展能看到并操作 audit 结果；五类检查的判定规则只有一份定义，CLI 与扩展不会出现「一个说弱、一个说不弱」。

### 1.2 非目标

自动修复（一键改弱密码）、zxcvbn 熵估算、泄露库离线镜像、审计历史与趋势、定时自动扫描。

### 1.3 交付物

| 交付物 | 说明 |
|---|---|
| `core::audit` | 五类检查纯函数 + HIBP k-anonymity 查询；`AuditOptions` 控制子集与阈值 |
| `GET /api/audit` | 受保护端点，`?offline=1&only=breached,reused&min_age=365`，返回结构化报告 |
| `sfox audit` | 改为调 API（有 token 或 `SECUREFOX_SESSION` 时）；无 token 回退本地计算 |
| 扩展「密码健康」页 | 入口在设置页「安全」组；五类分组；每条可跳编辑 |

## 2. 前提与约束

- 已确认事实：audit 逻辑现只在 `cli/src/commands/audit.rs`；`core`/`api` 零引用；扩展无任何 audit 入口。
- HIBP `range/{prefix}` 端点已实测可达（返回 2008 条后缀）；k-anonymity 只发 SHA-1 前 5 位。
- 硬约束：泄露查询仍由本机服务发起，密码与完整哈希不出本机；audit 不改任何数据。
- `sha1` 已在依赖树（经 `totp-rs`）；`reqwest` 已是 `cli` 依赖；`core`/`api` 新增依赖前先确认复用可能。

## 3. 方案摘要

1. **core**：新建 `audit.rs`，公开 `run_audit(&Vault, &AuditOptions, &dyn BreachLookup) -> AuditReport`。`BreachLookup` 是 trait，生产实现用 `reqwest`，测试用内存假实现，网络不进单测。
2. **api**：`GET /api/audit` 调 `core::audit::run_audit`，泄露查询用 `tokio::task::spawn_blocking` 包裹阻塞 HTTP，避免阻塞异步运行时。
3. **cli**：`audit` 优先调 `/api/audit`；无服务或无 token 时回退本地 `core::audit::run_audit`。渲染逻辑保留在 CLI。
4. **扩展**：`lib/api/audit.ts` 调端点；`components/HealthView.tsx` 渲染；设置页「安全」组加「密码健康」项。

## 4. 任务表

| ID | 任务 | 动作 | 验收点（DoD） | 依赖 |
|---|---|---|---|---|
| T01 | core 下沉 | 新建 `core/src/audit.rs`，搬迁 `domain_of`/`classify_weak`/`HIGH_VALUE_DOMAINS`/五类检查；定义 `AuditOptions`/`AuditReport`/`Finding`/`ReuseGroup`/`BreachLookup` trait；`lib.rs` 注册 | core 单测覆盖：弱密码三档、域名解析（含 `www.` 前缀与端口）、高价值匹配、重复分组、stale 阈值边界、健康条目零发现；`cargo test -p securefox-core` 全绿 | — |
| T02 | api 端点 | `handlers/audit.rs` 新增 `audit` handler；`GET /api/audit` 挂到受保护路由；query 参数解析 | api 集成测试：锁定→401；解锁→200 且 `scanned` 等于条目数；`offline=1` 时 `breach_lookup="off"`；`only=weak` 时其余数组为空 | T01 |
| T03 | cli 改调 API | `commands/audit.rs` 拆成「取报告」与「渲染」；有 token 调 `/api/audit`，否则 `core::audit::run_audit` | 现有 3 项 audit 集成测试不改断言仍通过；新增「有 token 时走 API」用例 | T02 |
| T04 | 扩展 API 层 | `lib/api/audit.ts`：`getAudit(options)` 调 `/api/audit`；类型定义进 `types/index.ts` | `tsc` 通过 | T02 |
| T05 | 扩展健康页 | `components/HealthView.tsx`：五类分组折叠、每条显示站点/用户名/原因、点击跳 `LoginDetailView`；顶部「重新扫描」；`offline` 开关 | `tsc` 通过；`wxt build` 通过；`assert-artifacts.sh` 新增「健康页文案进 bundle」断言 | T04 |
| T06 | 导航入口 | 设置页「安全」组加「密码健康」项，描述显示问题总数；`uiStore.activeView` 增 `health` | 进入设置→点「密码健康」→显示报告；返回键回设置 | T05 |
| T07 | 文档与门禁 | SPEC §3 加端点与页面；`assert-artifacts.sh` 加健康页断言；决策笔记「audit 下沉服务端」 | notes 校验通过；`verify.sh` 全绿 | T06 |

## 5. 测试矩阵

| 层 | 覆盖 | 命令 |
|---|---|---|
| core 单测 | 判定规则、分组、阈值、trait 假实现 | `cargo test -p securefox-core audit` |
| api 集成 | 401/200/参数过滤 | `cargo test -p securefox-api --test http_api audit` |
| cli 集成 | 离线四类、干净库、真实 HIBP、API 路径 | `cargo test -p securefox-cli --test cli audit` |
| 扩展 | 类型、构建、产物断言 | `pnpm compile && pnpm build && ./scripts/assert-artifacts.sh` |

## 6. 风险与回滚

- **阻塞异步运行时**：泄露查询是阻塞 HTTP，必须在 `spawn_blocking` 里跑；否则拖慢所有并发请求。回滚：端点返回 503。
- **扩展弹窗首开变慢**：健康页不在首屏加载，只在进入时请求；不预取。
- **判定规则漂移**：CLI 本地回退路径与 API 共用同一个 `core::audit`，无漂移可能。

## 7. 执行顺序与提交切分

T01 → T02 → T03 并行 T04 → T05 → T06 → T07。提交切分：`feat(core)` / `feat(api)` / `refactor(cli)` / `feat(extension)` / `docs`。

