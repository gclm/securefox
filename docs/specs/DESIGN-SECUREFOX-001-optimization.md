# DESIGN-SECUREFOX-001 全链路优化技术设计

| 项 | 值 |
|---|---|
| 状态 | 待评审 |
| 版本 | v0.2 |
| 日期 | 2026-12-14 |
| 上游依据 | SPEC-SECUREFOX-001 v0.6、PRD-001 v0.6、CONTEXT-001 v0.6 |
| 变更摘要 | 新增 §2.5 参考 Bitwarden `bw sync` 的取舍；`sync` 默认改 `pull`、删除 `--force`、`status` 枚举同构、新增写前对齐（FR-31/32） |

## 1. 目标与约束

**目标**：在不更换现有 UI 视觉风格、不改变 `vault.sf` 加密格式的前提下，交付 SPEC v0.5 的 30 条 FR 与 30 条 AC。

**硬约束**：

1. 技术栈不变：Rust Workspace（`core`/`api`/`cli`）+ Axum + WXT/React/Zustand；不引入数据库、不外引状态管理库。
2. 数据兼容：`vault.sf` 与 Bitwarden JSON **导入导出双向兼容**（避免与同步方向混淆），新增字段全部为可选字段。
3. 发布形态唯一：`vendored-ssl` 静态链接；macOS 服务管理唯一 `launchd`。
4. 本地 API 仅监听 `127.0.0.1:8787`。

**关键既有事实（源码核实）**：

| 事实 | 出处 | 对本设计的影响 |
|---|---|---|
| `smart_sync()` 在 pull 失败后仍继续 push | `core/src/git_sync.rs:467-498` | 必须改为 fail-fast（FR-27） |
| `resolve_conflicts()` 直接采用远端版本并写索引 | `core/src/git_sync.rs:297-316` | 冲突场景会静默丢弃本地改动，必须改为显式待决（FR-28） |
| `has_remote_updates()` 内含 fetch | `core/src/git_sync.rs:428-464` | `sync status` 默认不可调用它（FR-26） |
| 后台周期拉取按 `RetryConfig::default()` 固定间隔执行，且不刷新内存 Vault | `api/src/lib.rs:136-191` | 需接入 FR-12 热刷新与 FR-30 的 `auto` 配置联动 |
| `auto_commit()` 使用 `index.add_all(["*"])` | `core/src/git_sync.rs:181` | 提交范围由 `.gitignore` 决定，设计需保持该约定 |
| CORS 为 `allow_origin(Any)` | `api/src/lib.rs:30-39` | 需改为来源谓词白名单（FR-14） |
| 6 个 CLI 命令转发至空实现、`totp` 硬编码假密钥 | `cli/src/commands/placeholder.rs:28-214` | 必须整体删除并真实实现（FR-21） |

## 2. 方案对比与取舍

### 2.1 网页内联填充的挂载方式

| 方案 | 做法 | 优点 | 代价 | 结论 |
|---|---|---|---|---|
| A 包裹宿主父节点（现状） | 给 `static` 定位的 input 外层插入 `position:relative` 的 wrapper | 实现简单，图标随输入框天然对齐 | 改写宿主 DOM：React/Vue 重渲染时节点被移除、布局错乱、控制台报错 | **放弃** |
| B 独立 Shadow DOM 悬浮层 | 在 `document.body` 挂 `position:fixed` 的 Shadow Host，用 `getBoundingClientRect` 定位到目标输入框右侧 | 零侵入、样式隔离、不受宿主 CSS 影响 | 需跟踪滚动/缩放/元素显隐，代码量更大 | **采用** |
| C `<dialog popover>` 锚定 | 用原生 popover + anchor positioning | 浏览器原生定位 | 兼容性不足（Firefox 未全面支持 anchor positioning） | 放弃 |

**采用 B**：`InlineAutofillIcon` 与三个菜单组件统一改为「Shadow Host + fixed 定位 + `ResizeObserver`/`scroll`/`resize` 跟踪」。断言点：挂载前后目标 `<input>` 的 `parentElement` 引用不变（NFR-03）。

### 2.2 写操作与 Git 推送的时序

| 方案 | 做法 | 优点 | 代价 | 结论 |
|---|---|---|---|---|
| A 持写锁同步推送（现状） | `update_vault()` 内直接 `auto_commit_push` | 语义简单 | 网络慢时整个 API 阻塞，P95 秒级 | **放弃** |
| B 写后释放锁，同步推送 | 先释放 `vault.write()`，再在主线程 push | 缓解锁阻塞 | 请求响应仍被网络耗时占据 | 放弃 |
| C 写盘即返回 + 后台单飞队列 | 落盘成功后投递到 `mpsc`，后台 worker 串行合并提交与推送 | API P95 < 200ms；推送天然串行去重 | 需暴露推送状态与失败重试 | **采用** |

**采用 C**：`SyncWorker` 单实例，收到信号后合并 200ms 窗口内的多次触发为一次 `auto_commit_push`；失败写入 `last_error` 并累加连续失败计数（供 FR-20 通知）。

### 2.3 健康检查与状态探测

| 方案 | 做法 | 优点 | 代价 | 结论 |
|---|---|---|---|---|
| A 保留 `/health` + `/api/status`（现状） | 扩展先 ping 再 status | 兼容既有调用 | 两次往返、两次之间状态可变、代码分散 | **放弃** |
| B 单一 `GET /api/status` | 一次返回健康 + Vault 存在性 + 锁定态 + 可选会话校验 | 单次往返、状态原子、无竞态 | 需移除 `/health` | **采用** |

**采用 B**：`/health` 路由删除；`auth_middleware` 路径白名单同步移除该项。`/api/status` 在携带有效 `Bearer` 时刷新会话过期时间，无 token 时按匿名查询返回。

### 2.4 CLI 指令文法

| 方案 | 做法 | 结论 |
|---|---|---|
| A 1Password `op` 风格 Noun-Verb | `item get/list`、`field=value` | 已评审放弃（本仓用户更习惯动词先行） |
| B Bitwarden `bw` 风格 Verb-Noun | `get password <q>`、`list items`、`list folders` | **采用**（CONTEXT 决策 9） |
| C 保留现有平铺命令 | 只补实现 | 放弃：`add/show/remove` 语义重叠、无对象维度、无法扩展 |

**采用 B**，并做两处主动改进：① 摒弃 `bw` 的 `encode`/base64 管道，`create`/`edit` 用直观 flags + 交互补全；② `get item` 默认遮罩密码，`--reveal` 才显示明文（`bw get item` 默认吐完整 JSON，脚本外场景易泄露）。

### 2.5 同步语义：参考 Bitwarden `bw sync` 的取舍

**`bw` 的官方设计（原文核实）**：

> `sync` **only performs a pull** from the server. Data is automatically pushed to the server any time you make a change to your vault (for example, `create`, `edit`, `delete`).

→ `bw` 的思路是把同步拆成两件互不重叠的事：**「写」自带推送**，**「sync」只负责把远端的新状态拉下来**。冲突被结构性避免了：服务端是唯一权威，条目级乐观锁（`revisionDate`）在服务端裁决，客户端拉到的就是最终结果，客户端从不做合并。`bw status` 返回扁平 JSON `{ serverUrl, lastSync, userEmail, userId, status }`，`status` ∈ `unlocked`/`locked`/`unauthenticated`。

**SecureFox 与 `bw` 的结构差异（决定哪些能抄、哪些不能）**：

| 维度 | Bitwarden `bw` | SecureFox | 可否照搬 |
|---|---|---|---|
| 中心的权力 | 中心**全权**：可拒绝写入、裁决冲突、分配 ID、保证条目级原子性 | 中心仅**ref 权威**：只裁定 fast-forward 合法性（拒收非快进），不读内容、不裁决对错；**合并权在客户端** | ✗ 冲突裁决位置不同 |
| 写路径 | 直接写服务器，写即同步 | 写本地 `vault.sf` + 后台异步 Git 推送 | ✓ 语义等价 |
| 冲突粒度 | 条目级（服务端乐观锁） | 文件级（单个加密 blob） | ✗ 需要显式冲突处理 |
| 撤销/历史 | 服务端版本历史 | Git history | ✓ 更强 |
| 离线 | 基本不可用（需连服务器解锁/同步） | 可离线读写（本地库常驻） | — 能力差异，非权威差异 |

**澄清：SecureFox 有中心，但中心不是内容权威。**

SecureFox 只配置一个 `origin` 远端，所有设备以它为汇聚点——**拓扑就是 hub-and-spoke，有中心**。区别不在「有没有中心」，而在**中心被授予了什么权力**：

| 层 | Bitwarden 中心（服务端） | SecureFox 中心（Git 远端） |
|---|---|---|
| 收不收这次写入 | 收——但先做乐观锁校验，过期就返回冲突 | 收——但只做 fast-forward 校验，落后就拒收（`non-fast-forward`） |
| 能不能合并内容 | 能，条目级服务端合并 | **不能**，远端是哑对象库，只存 blob/tree/commit |
| 冲突在哪消解 | 中心裁决，客户端拿结果 | **客户端 merge 时发现**，需人决策 |
| 写入何时算成功 | 中心返回 200 才算 | **本地 commit 就算成功**，推送是后置动作 |

因此「本地先提交、中心后接受」不是「本地是权威」，而是**写入路径与汇聚路径解耦**：本地提交立即可写（离线可用），远端只负责让各设备的提交在 fast-forward 前提下汇聚。这正是为什么必须保留客户端 merge 与冲突显式化（§4.2），而不能像 `bw` 那样「拉到即整体替换」。

**两条前提，必须写死**：

1. **拓扑前提：单一 upstream 远端**。SecureFox 只认一个 `origin`（`SECUREFOX_REMOTE` 可改名前缀但不支持多远端并行同步）。若用户为多设备各配不同 fork，则「中心」不再唯一，本节结论失效——`sync doctor` 需检测并告警多远端配置。
2. **远端权力取决于实现，不是恒定「只做快进校验」**。裸库默认只拒非快进；但托管平台（GitHub/Gitee 等）可启用分支保护、`pre-receive` 钩子、签名校验，届时中心会获得更多否决权（例如直接拒收、要求 PR）。设计不假设远端能力，只依赖最小共集：**「远端可以拒，但不能替我们合并」**。

**可移植的 4 条，已落入 FR-27 / FR-31 / FR-32**：

1. **默认单向**：既然写操作已由 `SyncWorker` 自动提交推送，`sync` 的职责就是「拉取对齐」。因此 `sfox sync` 无子命令等价 `sfox sync pull`，与 `bw sync` 语义一致；双向仅在显式 `sync run` 时执行。
2. **取消强推**：`bw` 连 push 命令都没有，天然不存在覆盖远端。SecureFox 保留 `push` 仅作「推送失败后的补偿」，但**删除 `--force` 与 `+refspec`**，让 Git 的非快进拒绝成为最后防线。
3. **状态枚举同构**：`status` ∈ `unconfigured`/`offline`/`locked`/`unlocked`，附 `lastSync`（ISO8601/null）与 `remoteUrl`；`sync status --last` 只吐时间戳。既对齐 `bw` 习惯，又与扩展四态同名，避免两套词汇。
4. **写前对齐**：`bw` 因写入必经中心校验而天然无冲突；SecureFox 用「写前先看 `behind`，中心领先（`behind > 0`）就先 pull 再写」，让写入也先经过一次中心对齐，把事后冲突前移为事前对齐。仅在 `sync auto` 下启用，拉取失败不阻断写入（降级为可能冲突），避免把网络故障升级为不可写。

**不照搬的部分**：不做「拉取即整体替换本地」——`bw` 能整体替换，是因为服务端持有唯一最新态且客户端从不在本地提交；SecureFox 的本地提交先于推送存在，整体替换会直接丢弃尚未推送的提交。因此 `pull` 走 Git 快进/合并语义，冲突走 §4.2 的待决机制。

## 3. 系统构成与架构

### 3.1 分层视图

```mermaid
graph TD
  subgraph Ext[浏览器扩展 WXT/React]
    UI[Popup UI] --> Store[Zustand Store]
    Store --> ApiClient[lib/api/client]
    CS[Content Script: 浮层+填充] --> BgSvc[Background SW]
  end
  subgraph Cli[CLI sfox]
    Cmd[clap 命令树] --> Session[SessionResolver]
    Session --> HttpApi[HTTP Client]
    Session --> Offline[离线直读 vault.sf]
  end
  subgraph Svc[本地服务 127.0.0.1:8787]
    ApiClient --> Axum[Axum Router]
    HttpApi --> Axum
    Axum --> Sec[Auth + CORS + RateLimit]
    Sec --> State[AppState]
    State --> Core[securefox-core]
    State --> Worker[SyncWorker 后台单飞]
  end
  Core --> Vault[(vault.sf)]
  Worker --> Git[(Git 远端)]
  Launchd[launchd] -.->|托管| Svc
```

### 3.2 模块职责

| 模块 | 职责 | 关键约束 |
|---|---|---|
| `core::models` | Vault/Item/Folder 数据模型，新增 `password_history` | 仅可选字段，`camelCase` 序列化 |
| `core::git_sync` | Git 读写、状态计算、合并与冲突待决 | 对外只暴露语义化方法，不含 UI |
| `core::crypto` / `storage` | 加解密与落盘 | 加密只在 `core` 内完成 |
| `api::state` | 内存 Vault、会话表、写盘编排 | 写锁不跨网络调用 |
| `api::sync_worker`（新增） | 后台串行推送、失败计数 | 单实例、去抖合并 |
| `api::session_gc`（新增） | 过期会话清理与内存清零 | 周期 ≤ 30s |
| `cli::commands` | 按动词分组的命令实现 | 全部真实实现，无空壳 |
| `cli::session`（新增） | 在线/离线会话解析 | 会话文件 `0600`，锁定时删除 |

### 3.3 扩展模块

| 文件 | 变更 |
|---|---|
| `entrypoints/popup/App.tsx` | 引入 `useConnectionState`，四态渲染（离线页/Setup/Unlock/Main），移除「失败即 Setup」分支 |
| `components/OfflineView.tsx`（新增） | 服务未运行说明、重试按钮、启动命令 `sfox service start` |
| `components/MainView.tsx` | 搜索框 `autoFocus`；底部/顶部补齐收藏与文件夹入口；移除快捷键 hook 调用 |
| `components/EntryList.tsx` | 卡片加「填充」主按钮（`stopPropagation`）；搜索扩展至 uri/notes；空状态按钮接 `setAddItemModalOpen` |
| `components/LoginDetailView.tsx` | 编辑态密码字段加「生成密码」内联生成器；详情态加密码历史折叠区 |
| `entrypoints/content/InlineAutofillIcon.ts` | 改为 Shadow Host + fixed 定位 + 位置跟踪 |
| `entrypoints/content/{CredentialMenu,CardMenu,IdentityMenu}.ts` | 菜单改为 Shadow 容器内渲染，事件不穿透宿主 |
| `entrypoints/content.ts` | 两步登录独立识别；原生 value setter 填充；移除逐字动画；`new-password` 生成入口；待保存凭据改 `storage.session` |
| `entrypoints/background.ts` | 角标三态；条目索引缓存；心跳检测离线并触发通知 |
| `hooks/useKeyboardShortcuts.ts` | 删除文件并清理引用 |

### 3.4 CLI 与运维模块

| 文件 | 变更 |
|---|---|
| `cli/src/main.rs` | 重写命令树为 `bw` 风格；移除全局 `✓ Success`；`stderr`/`stdout` 分离；恢复 `-V` |
| `cli/src/commands/*` | 删除 `placeholder.rs`；新增 `list/get/create/edit/delete/generate/import/export/sync/resolve/doctor/completion` |
| `cli/src/session.rs`（新增） | 探测 `GET /api/status` → 有会话走 HTTP，无服务走离线直读 |
| `cli/src/commands/service_*.rs` | 删除全部 `is_brew_install` 分支；路径改 `~/.local/bin/securefox`；新增 `logs` |
| `Makefile` | `install/update/dev` 目标改用户目录 + 创建 `sfox` 软链；移除 brew 分支 |

## 4. 数据与状态

### 4.1 数据模型变更

```rust
/// Bitwarden 兼容：passwordHistory: [{ lastUsedDate, password }]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordHistoryEntry {
    // 用 String 而非 Zeroizing<String>：解锁期间整个 Vault 本就以明文驻留内存，
    // 单字段 zeroize 不增加实际保护，却会给 serde 往返带来额外约束。
    // 历史条目随 Vault 一起在锁定时释放。
    pub password: String,
    pub last_used_date: DateTime<Utc>,
}

// Item 新增可选字段（置于 reprompt 之后，保持字段顺序稳定）
#[serde(skip_serializing_if = "Option::is_none", default)]
pub password_history: Option<Vec<PasswordHistoryEntry>>,
```

- 归档规则：新旧密码均非空且不相等时，把**旧密码**追加到列表头部；裁剪至 5 条。
- 递归归档：`item edit`/`PUT /api/items/:id` 检测到 `login.password` 变化即归档；网页「更新密码」流程调用同一路径，保证只有一个归档实现点。
- 旧 Vault 无该字段时反序列化为 `None`，序列化时省略，保证向前兼容。

### 4.2 同步状态机

**状态常量**（`core::git_sync::SyncState`）：

| 状态 | 判定条件（按优先级从高到低） |
|---|---|
| `conflicted` | 存在 `MERGE_HEAD` 或索引含冲突项 |
| `error` | `last_error` 非空且未因成功操作清除 |
| `unconfigured` | 未设置 `remote_url` |
| `unknown` | 无 `refs/remotes/<remote>/<branch>` 或本地无 HEAD |
| `diverged` | `ahead > 0 && behind > 0` |
| `local-ahead` | `ahead > 0 && behind == 0` |
| `remote-ahead` | `ahead == 0 && behind > 0` |
| `clean` | `ahead == 0 && behind == 0 && dirty == 0` |

其中 `ahead`/`behind` 由 `repo.graph_ahead_behind(HEAD, refs/remotes/<remote>/<branch>)` 计算，**不触发网络**。

**转移表**：

| 当前 | 动作 | 结果 |
|---|---|---|
| `unconfigured` | `sync remote <url>` | `unknown` |
| `unknown` | `sync pull` / `sync status --fetch` | `clean` / `remote-ahead` / `diverged` |
| `clean` | 本地写操作 | `local-ahead` |
| `clean` / `remote-ahead` | `sync pull`（快进） | `clean` |
| `local-ahead` | `sync push` | `clean` |
| `diverged` | `sync run`：pull → merge → push 全成功 | `clean` |
| `diverged` | pull 阶段冲突 | `conflicted` |
| `conflicted` | `sync resolve --theirs/--ours` | `local-ahead` |
| `conflicted` | `sync resolve --abort` | 回滚到合并前（`diverged`） |
| 任意 | 网络/鉴权失败 | `error`（记录 `last_error` 类别） |
| `error` | 下一次成功操作 | 目标态并清空 `last_error` |

**fail-fast 规则**：`sync run` 中 pull 返回错误时直接返回非零，**不进入 push 阶段**；`sync` 无子命令等价 `sync run`。

**冲突处理**：`merge_trees` 产生冲突时不再调用旧的 `resolve_conflicts`，改为：① 先把当前 `vault.sf` 复制到 `backups/vault-<unix_ts>.sf`；② 写 `MERGE_HEAD` 与冲突索引，保持待决态；③ 返回 `SyncError::Conflict` 携带冲突路径。

**说明**：`vault.sf` 是单文件加密库，进程内无主密码时无法做结构合并，因此冲突按**整文件粒度**处理，`--theirs`/`--ours` 语义为「取远端整库」/「保留本地整库」。设计明确不再声称支持 JSON 三方合并。

### 4.3 会话与限流状态

| 状态 | 结构 | 生命周期 |
|---|---|---|
| 会话表 | `RwLock<HashMap<token, Session>>` | 每次成功鉴权刷新 `expires_at` |
| 解锁失败计数 | `RwLock<HashMap<client_key, FailureWindow>>` | 连续 5 次失败后锁定 60s，成功即清零 |
| 条目索引缓存 | 扩展 `background` 内存 Map（按 tabId/url 归属） | 增删改、同步完成、锁定时整体失效 |
| 待保存凭据 | 扩展 `chrome.storage.session` | TTL 120s 或消费后立即删除 |

`Session` 内 `master_password` 改为 `Zeroizing<String>`；`session_gc` 任务每 30s 清理过期会话，当会话表为空时把 `AppState.vault` 置 `None`（FR-15）。

## 5. 接口与协议

### 5.1 本地 HTTP API

| 方法 | 路径 | 鉴权 | 说明 |
|---|---|---|---|
| GET | `/api/status` | 可选 | 统一状态：`{ status, service, version, vault_exists, locked, session_valid, keychain_unlock_enabled }`；带有效 token 时刷新会话 |
| POST | `/api/unlock` | 否（受限流） | 解锁，失败计数与冷却 |
| POST | `/api/lock` | 是 | 锁定并清空内存 Vault |
| POST | `/api/unlock/keychain` | 否 | 钥匙串快捷解锁；开关关闭返回 `403` |
| GET | `/api/items` | 是 | 支持 `search`/`domain`/`folder_id`/`type`/`favorite` 过滤 |
| GET/PUT/DELETE | `/api/items/:id` | 是 | 详情/更新（触发密码历史归档）/删除 |
| GET/POST | `/api/folders` | 是 | 文件夹列表/创建 |
| PUT/DELETE | `/api/folders/:id` | 是 | 重命名/删除 |
| POST | `/api/generate/password` | 是 | 密码生成 |
| GET | `/api/items/:id/totp` | 是 | 真实 TOTP |
| POST | `/api/sync/pull` | 是 | 拉取并热刷新内存 Vault |
| POST | `/api/sync/push` | 是 | 入队异步推送 |
| GET | `/api/sync/status` | 否 | 8 态同步状态 + `ahead/behind/last_error/auto` |
| POST | `/api/sync/clone` | 否 | 新机器克隆 |
| GET | `/health` | — | **删除** |

### 5.2 安全中间件

```rust
// CORS：仅允许扩展来源与本机显式白名单
let cors = CorsLayer::new()
    .allow_origin(AllowOrigin::predicate(|origin, _| {
        let o = origin.as_bytes();
        o.starts_with(b"chrome-extension://")
            || o.starts_with(b"moz-extension://")
            || o == b"http://127.0.0.1:8787"
    }))
    .allow_methods([GET, POST, PUT, DELETE, OPTIONS])
    .allow_headers(Any);
```

解锁限流：`ApiError::RateLimited { retry_after }` → `429` + `Retry-After` 头。

### 5.3 CLI 分层与输出契约

```
main.rs        clap 解析 → Command enum
  └ commands/  每个动词一个模块，只做参数校验与结果编排
      └ session.rs  SessionResolver::new() → Online(HttpClient) | Offline(VaultStorage)
          └ core::*   仓储/加密/TOTP 复用
```

**输出契约**：

| 通道 | 内容 |
|---|---|
| `stdout` | 仅业务结果：人类表格、`--format json` 的 JSON、字段直取的纯值 |
| `stderr` | 进度、警告、错误、`--verbose` 日志 |
| 退出码 | `0` 成功；`1` 一般错误；`2` 参数错误；`3` 查询歧义（非 TTY 多候选）；`4` 鉴权失败；`5` 网络错误 |

字段直取（`get username/password/totp/uri`、`generate`）输出**纯值且不带换行**（等价 `op read --no-newline` 的语义），便于 `$(sfox get password github)`。

### 5.4 sync 子命令契约

| 命令 | 网络 | 写盘 | 语义 |
|---|---|---|---|
| `sync status [--last]` | 否 | 否 | 读本地缓存引用算 8 态；`--last` 只输出 ISO8601 时间戳 |
| `sync status --fetch` | 是 | 仅更新远端跟踪引用 | 先 fetch 再算状态 |
| `sync`（默认） | 是 | 是 | 等价 `sync pull`，仅拉取对齐（对齐 `bw sync`） |
| `sync run [--dry-run]` | 是 | 是 | 显式双向：pull→冲突检查→push，fail-fast |
| `sync pull [--dry-run] [--strategy]` | 是 | 是（fast-forward 或合并提交） | `merge` 允许生成合并提交；`ff-only` 遇非快进直接报错 |
| `sync push [--dry-run]` | 是 | 否 | 仅推送本地领先提交；**无 `--force`**，非快进由 Git 拒绝 |
| `sync resolve --list` | 否 | 否 | 列冲突文件 |
| `sync resolve --theirs/--ours` | 否 | 是（含备份） | 决策并提交 |
| `sync resolve --abort` | 否 | 是 | `reset --hard ORIG_HEAD` |
| `sync log` | 否 | 否 | 读 git log |
| `sync remote [<url>|--unset|test]` | `test` 联网 | 是/否 | 远端管理 |
| `sync clone <url>` | 是 | 是 | 新机器克隆 |
| `sync auto [on|off]` | 否 | 是（config） | 写 `sync_config` 并通知 API 重启周期任务 |
| `sync doctor` | 可选 | 否 | 逐项诊断，只读 |

**`--dry-run` 口径**：不联网、不写盘、不建提交，仅基于**当前已知**的远端跟踪引用预演并打印将要发生的动作；需要最新远端信息时先执行 `sync status --fetch`。

## 6. 迁移、兼容与回滚

| 项 | 迁移步骤 | 兼容策略 | 回滚 |
|---|---|---|---|
| CLI 指令集 | 删除 `placeholder.rs` 与旧平铺命令，文档与 `completion` 同步更新 | 不保留旧命令兼容层（CONTEXT 决策 9） | 重新安装旧版本二进制；`vault.sf` 未受影响 |
| 安装路径 | `make update` 写入 `~/.local/bin/securefox` 并建 `sfox` 软链；plist 指向新路径 | 保留对 `/usr/local/bin` 只读兼容：若存在旧二进制则提示手工删除 | 修改 plist 指回旧路径并 `launchctl bootout/bootstrap` |
| `/health` 下线 | 删除路由与中间件白名单 | 全仓无调用方（已核实） | 恢复路由注册 |
| CORS 收紧 | 改为来源谓词白名单 | 扩展来源自动放行；本机调试需用 `http://127.0.0.1:8787` | 临时改回 `AllowOrigin::any()` 并重启服务 |
| `passwordHistory` | 新增可选字段 | 旧库反序列化为 `None`，序列化省略 | 删除字段定义即可，旧库不受影响 |
| 同步冲突策略 | 由「静默取远端」改为「待决 + 备份」 | 已产生的历史合并提交不受影响 | 重建索引后按旧逻辑处理（不建议） |

**上线前备份**：执行 `cp ~/.securefox/vault.sf ~/.securefox/backups/vault-$(date +%s).sf`。

## 7. 测试设计（AC → TC）

| AC | TC | 测试层 | 关键断言 |
|---|---|---|---|
| AC-01 | TC-01 | 扩展 E2E | 仅 1 次 `/api/status`；渲染离线页；角标 `!` |
| AC-02 | TC-02 | 接口 + 扩展 | `/api/status` 返回 `locked`/`session_valid`；`/health` 返回 404 |
| AC-03 | TC-03 | 组件单测 | `autoFocus` 生效；按域名命中 |
| AC-04 | TC-04 | 组件单测 | 填充按钮 `stopPropagation`；标题区进详情 |
| AC-05 | TC-05 | 组件单测 | 空状态按钮触发 `setAddItemModalOpen(true)` |
| AC-06 | TC-06 | 组件单测 | 生成器回填后其余字段不变 |
| AC-07 | TC-07 | 浏览器 E2E | `parentElement` 引用不变、无控制台错误 |
| AC-08 | TC-08 | 浏览器 E2E | 两步登录两页分别识别并填充 |
| AC-09 | TC-09 | 浏览器 E2E | 新密码与确认密码一致 |
| AC-10 | TC-10 | 浏览器 E2E | `storage.local` 无明文；站点忽略生效 |
| AC-11 | TC-11 | 接口 + 组件 | 文件夹 CRUD 与收藏持久化 |
| AC-12 | TC-12 | 集成（双仓库） | 拉取后内存 Vault 含远端条目，本地新增不覆盖 |
| AC-13 | TC-13 | 集成（延迟远端） | API < 200ms；`/api/sync/status` 记录错误 |
| AC-14 | TC-14 | 接口安全 | 恶意 Origin 被拒；6 次失败返回 429 |
| AC-15 | TC-15 | 集成 | 30s 后 `locked: true`，旧 token 401 |
| AC-16 | TC-16 | 接口 + 组件 | 关闭时 403；开启后可解锁；关闭后清除条目 |
| AC-17 | TC-17 | 接口 + 集成 | 过滤准确；切 5 标签仅 1 次全量请求 |
| AC-18 | TC-18 | 脚本 | `otool -L` 无 Homebrew 库；`sfox` 软链存在；无 `brew services` | 
| AC-19 | TC-19 | Rust 单测 + 集成 | 历史倒序、裁剪 5 条、导出含 `passwordHistory` |
| AC-20 | TC-20 | 扩展单测 | 冷却窗口内不重复通知 |
| AC-21 | TC-21 | CLI 集成 | 全部命令真实生效；无 `placeholder.rs`；TOTP 非硬编码 |
| AC-22 | TC-22 | CLI 管道测试 | `stdout` 纯净、无 ANSI、退出码 0 |
| AC-23 | TC-23 | CLI 集成 | TTY 交互选择；非 TTY 退出码 3 并列候选 |
| AC-24 | TC-24 | CLI + 服务 | 在线免输密码；离线回退；`lock` 删会话文件 |
| AC-25 | TC-25 | CLI 集成 | `logs` 输出尾部；`completion zsh` 可 `source` |
| AC-26 | TC-26 | Rust 单测 | 5 种构造场景的 `state` 与 `ahead/behind` 断言；无网络调用 |
| AC-27 | TC-27 | 集成（坏远端） | 退出码 5/4；无新提交、远端未变；`status` 为 `error` |
| AC-28 | TC-28 | 集成（冲突） | 退出非零；无合并提交；`vault.sf` 仍为本地版本；状态 `conflicted` |
| AC-29 | TC-29 | 集成（冲突） | `--list/--theirs/--ours/--abort` 各自生效且均有备份 |
| AC-30 | TC-30 | CLI 集成 | `log` JSON 合法；`remote test` 不落盘；`auto` 生效；`doctor` 只读 |
| AC-31 | TC-31 | CLI + 接口 | `status` 枚举四值正确；`lastSync` 为 null/ISO8601；`bw` 同构字段名 |
| AC-32 | TC-32 | 集成（双仓库） | 写前自动对齐；两地条目集合一致；`sync status` 为 `clean` |

**分层与命令**：

| 层 | 范围 | 命令 |
|---|---|---|
| L1 单元 | `core`/`cli` 纯逻辑 | `cargo test -p securefox-core -p securefox-cli` |
| L2 接口 | Axum 路由 | `cargo test -p securefox-api` |
| L3 集成 | 本地服务 + 临时 Git 远端 | `cargo test --test integration` |
| L4 端到端 | 扩展 + 真实浏览器 | `pnpm compile && pnpm build`，Playwright 手测脚本 |

## 8. 风险与未决项

| 风险 | 影响 | 缓解 |
|---|---|---|
| 无主密码时无法结构合并 `vault.sf` | 冲突只能整库二选一 | 强制备份 + `--abort`；文档明确口径 |
| ~~`--force` 推送覆盖远端~~ | ~~数据丢失~~ | **已消除**：不提供 `--force`，非快进推送由 Git 直接拒绝（FR-27） |
| 扩展四态机与服务状态竞态 | 误判离线 | 单接口单次往返；重试退避 3 次后才判定 `OFFLINE` |
| Shadow DOM 在部分站点被 CSP 限制 | 图标不显示 | 失败时降级为 `position:fixed` 普通元素并记录诊断 |
| 删除旧 CLI 命令 | 既有脚本失效 | 仓库内无脚本依赖；README/CLAUDE.md 同步更新 |

**未决项**：无阻断项。评审通过后进入 PLAN 阶段。
