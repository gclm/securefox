# SPEC-SECUREFOX-001 SecureFox 全链路优化与浏览器插件/CLI 规格

| 项 | 值 |
|---|---|
| 状态 | 已冻结 |
| 版本 | v0.6 |
| 日期 | 2026-12-14 |
| 上游依据 | PRD-001 v0.6、CONTEXT-001 v0.6 |
| 变更摘要 | CR-02：`sync` 8 态状态机 + 冲突显式化；CR-03：对齐 Bitwarden `bw sync` 语义（`sync` 默认仅 pull、去掉 `--force` 强推、状态枚举同构、新增写前对齐），新增 FR-31..32 / AC-31..32 |

## 1. 范围

本规格覆盖 SecureFox 仓库三部分行为契约：

1. **浏览器扩展（`extension/`）**：单接口四态状态机、沿用现有视觉风格的弹窗检索与卡片交互、编辑页密码生成器、密码历史查看、收藏与文件夹筛选、无侵入内联图标与两步登录/SPA 填充、智能保存/更新提示、离线/同步异常通知。
2. **本地服务与核心库（`core/`、`api/`）**：合并后的 `/api/status` 入口、会话定时清理与内存清零、CORS 与后端解锁限流、异步 Git 推送与拉取热刷新、列表过滤与文件夹 CRUD、可选钥匙串解锁端点、Bitwarden 兼容 `passwordHistory` 归档。
3. **CLI 与构建运维（`cli/`、`Makefile`）**：Bitwarden `bw` 风格 Verb-Noun 指令集重构、直观 flags 与洁净流输出、本地服务会话复用与离线回退、macOS 仅保留 `launchd` 服务管理（移除 `brew services`）、统一安装 `~/.local/bin/securefox` 与 `sfox` 软链、静态链接构建与版本号同步。

明确排除：浏览器扩展快捷键、UI 视觉换肤、Homebrew 服务管理、`/usr/local/bin` 路径兼容、旧 `add`/`show`/`remove` 命令兼容层、云托管同步、Safari 扩展。

## 2. 术语

| 术语 | 定义 |
|---|---|
| 本地服务 | 运行于 `127.0.0.1:8787` 的 SecureFox API 守护进程（macOS 唯一由 `launchd` 管理） |
| 统一状态接口 | `GET /api/status`，单次请求同时承担健康检查、Vault 存在性、锁定态与可选 Bearer Token 校验职责 |
| 离线态 | 扩展在超时窗口内无法连通 `GET /api/status` 的运行状态 |
| 无侵入浮层 | 挂载于独立顶层 Shadow DOM 容器、通过坐标跟踪目标输入框且不移动或包裹宿主原 DOM 节点的 UI 元素 |
| 两步登录 | 用户名/邮箱输入框与密码输入框分处不同步骤或视图的登录流程 |
| 密码历史 | 登录项 `passwordHistory` 列表，记录被替换的旧密码及替换时间戳（Bitwarden 兼容结构） |
| 中心（upstream） | 唯一配置的 Git 远端（默认 `origin`）。具备 **ref 权威**（可拒收非快进推送），但**不具备内容裁判权**——合并只能发生在客户端 |
| `bw` 风格 Verb-Noun 指令集 | 顶层为直观动作动词（`unlock`/`lock`/`status`/`list`/`get`/`create`/`edit`/`delete`/`sync`/`generate`/`import`/`export`/`service`），二层指定对象或字段（`items`/`folders`/`password`/`totp`/`uri`）的 CLI 规范 |

## 3. CLI 目标指令树（复用 Bitwarden `bw` 风格 + 直观 flags）

```text
securefox (软链别名: sfox)
全局参数:
  --vault <path>              Vault 目录路径 (env: SECUREFOX_VAULT, default: ~/.securefox)
  --format <human|json>       输出格式 (env: SECUREFOX_FORMAT, default: human)
  --raw                       纯值输出（无装饰、无颜色，便于命令替换）
  --session <token>           显式会话 token (env: SECUREFOX_SESSION)
  --no-color                  禁用 ANSI 颜色 (env: NO_COLOR)
  -v, --verbose               调试日志（输出至 stderr）
  -V, --version               显示版本信息

顶层命令:
├── version                   详细版本与构建信息
├── init                      初始化密码库 [--remote <url>] [--kdf argon2|pbkdf2]
├── login                     解锁本地服务并把 token 存到 ~/.securefox/session（0600），之后命令免密
├── logout                    锁定本地服务并删除 token
├── status                    全局总览（服务状态、锁定态、同步态、条目/文件夹计数）
├── audit                     密码健康报告（只读）：已泄露/重复使用/弱密码/长期未换/高价值站点无 2FA
│                             有 token 时走 GET /api/audit（服务端计算），否则本地计算；判定规则只在 core::audit 一处
│     [--offline] [--only breached,reused,weak,stale,no2fa] [--min-age 365]
│     有问题时退出码 1（与 grep 一致，便于 CI 门禁）；泄露查询走 HIBP k-anonymity，
│     仅发送 SHA-1 前 5 位十六进制，密码与完整哈希不出本机
├── list
│   ├── items   [query] [--search <q>] [-t|--type login|card|note|identity] [-f|--folder <name>] [--favorite]
│   └── folders [--search <q>]
├── get
│   ├── item     <query> [--reveal] [-c|--copy]
│   ├── username <query> [-c|--copy]
│   ├── password <query> [-c|--copy]
│   ├── totp     <query> [-c|--copy]
│   ├── uri      <query> [-c|--copy]
│   └── folder   <query>
├── create
│   ├── item     [name] [-t|--type login|card|note|identity] [-u|--username <u>]
│   │            [-p|--password <p>] [-g|--generate] [--url <url>] [--totp <uri>]
│   │            [--folder <name>] [--favorite]
│   └── folder   <name>
├── edit
│   ├── item     <query> [--name <n>] [-u|--username <u>] [-p|--password <p>] [-g|--generate]
│   │            [--url <url>] [--totp <uri>] [--folder <name>] [--favorite <true|false>]
│   └── folder   <name> --to <new>
├── delete
│   ├── item     <query> [--force]
│   └── folder   <name> [--force]
├── generate                  生成随机密码 (别名: gen)
│     [-l|--length 20] [--no-numbers] [--no-symbols] [--no-uppercase] [--no-lowercase]
│     [--exclude-similar] [-c|--copy]
├── vault
│   ├── init    [--remote <url>] [--kdf argon2|pbkdf2]   创建密码库
│   ├── verify               只验证主密码能解密，不建立会话
│   ├── import  <file> [--from bitwarden]
│   └── export  <file> [--to bitwarden]
├── sync                      (默认 = sync pull；对齐 Bitwarden：写操作已自动推送，sync 只负责拉取对齐)
│   ├── pull   [--dry-run] [--strategy merge|ff-only]    默认动作：拉取并对齐远端
│   ├── full   [--dry-run]     显式双向补偿：pull → 冲突即停 → push；pull 失败绝不 push
│   ├── status [--fetch] [--last] [--format json]
│   │                          8 态判定 + ahead/behind/脏文件/上次同步/上次错误；默认只读本地缓存 ref
│   │                          --fetch 才联网更新跟踪引用；--last 仅输出上次同步的 ISO8601 时间戳
│   ├── push   [--dry-run]     补偿推送本地领先提交；**不支持强推**，非快进推送一律失败
│   ├── resolve [--list] [--theirs] [--ours] [--abort]
│   │                          冲突显式化：--list 列出待决冲突；--theirs/--ours 二选一并自动备份；
│   │                          --abort 回滚本次合并到 ORIG_HEAD
│   ├── log    [--limit 10] [--format json]      最近同步提交记录
│   ├── remote                                  显示当前远端与分支
│   ├── remote <url>                            设置/更新远端
│   ├── remote --unset                          解绑远端（保留本地仓库与历史）
│   ├── remote test                             连通性与鉴权探测（等价 ls-remote，不落盘）
│   ├── clone  <url> [--dir <path>]             新机器：从远端克隆密码库
│   ├── auto                                    显示自动同步配置
│   ├── auto on [--interval 600]                开启周期自动同步
│   ├── auto off                                关闭周期自动同步
│   └── doctor                                  诊断：git 可用/远端可达/鉴权/锁文件/未提交变更/时钟偏差
├── service                   (macOS 仅 launchd，移除全部 brew services)
│   ├── install               只注册 LaunchAgent（写 plist，**不启动**）
│   ├── start                 启动已注册的 agent
│   ├── uninstall             卸载并停止 LaunchAgent
│   ├── start / stop / restart
│   ├── status
│   └── logs   [-n 50] [-f|--follow]
└── completion <zsh|bash|fish>
```

## 4. 功能需求

| FR | 描述 | 输入 | 输出 | 约束 |
|---|---|---|---|---|
| FR-01 | 单一接口健康与四态判定 | `GET /api/status`（可选带 `Authorization: Bearer <token>`）响应或网络超时/失败 | 在线返回 `{ status: "ok", service, version, vault_exists, locked, session_valid, keychain_unlock_enabled }`；扩展进入 `OFFLINE` / `SETUP` / `LOCKED` / `UNLOCKED` | 下线冗余 `/health` 路由；带有效 token 请求 `/api/status` 时刷新会话过期时间；网络异常必须进入 `OFFLINE`，严禁落入 `SETUP` |
| FR-02 | 扩展图标与角标三态区分 | 服务连通态、解锁态、当前标签页匹配条数 | 离线显示红色 `!` 角标；锁定清空匹配数并呈现锁定态标识；解锁且有匹配显示匹配条数 | 切标签页或周期探测时自动更新 |
| FR-03 | 弹窗自动聚焦与全字段搜索 | 用户打开弹窗并输入关键字 | 实时过滤匹配项 | 沿用现有 UI 视觉风格；打开登录列表自动聚焦搜索框；搜索匹配名称、用户名、所有关联 URI/域名与备注（不区分大小写） |
| FR-04 | 登录条目卡片显式填充与详情分流 | 点击卡片「填充」主按钮或卡片其余区域 | 点「填充」直接填入当前激活标签页并提示结果；点卡片其余区域进入详情页 | 保留用户名、密码与 TOTP 快捷复制；按钮点击不冒泡进详情；移除失效拖拽引导与全部快捷键监听器 |
| FR-05 | 弹窗空状态与中文文案一致 | 密码库为空或触发通知 | 空状态「添加第一个密码」打开新增弹窗；全界面通知与按钮统一简体中文 | 禁止残留「功能开发中」占位提示或英文通知 |
| FR-06 | 登录项编辑页内嵌密码生成器 | 在已有登录项编辑态点击「生成密码」 | 展开内嵌密码生成器并一键将生成的强密码填入密码输入框 | 支持长度与字符集选项、明文查看，采用新密码不丢失其他已编辑字段 |
| FR-07 | 网页无侵入内联图标与菜单 | 网页出现登录、改密、信用卡或身份输入框 | 在输入框内右侧悬浮显示图标，点击展示凭据或操作菜单 | 禁止移动、包裹或修改宿主 `<input>` 父子 DOM 树；滚动/缩放时同步位置或收起 |
| FR-08 | 两步登录与现代框架表单填充 | 用户触发填充（弹窗或内联菜单） | 即时写入匹配字段并派发框架可识别事件 | 支持独立用户名页、独立密码页、常规双框页与 React/Vue 受控输入框；移除阻塞式逐字打字动画 |
| FR-09 | 网页注册/改密表单内联密码生成 | 网页出现新密码框（`autocomplete="new-password"` 或双密码确认框） | 内联菜单提供「生成并填充强密码」，同步填入新密码与确认密码框 | 生成后可一键复制并衔接后续保存/更新提示 |
| FR-10 | 智能凭据捕获与保存/更新提示 | 网页表单提交或 SPA 登录/改密提交 | 新账号提示「保存」，同站同用户名密码变更提示「更新」，完全一致不提示 | 待确认凭据仅存短期内存/会话态（TTL ≤ 120s），禁止写入 `chrome.storage.local`；支持「本次忽略」与「此站点不再提示」 |
| FR-11 | 收藏与文件夹导航及管理 | 扩展或 API 切换收藏/文件夹筛选与文件夹 CRUD | 视图按筛选展示；变更实时持久化并刷新 | 后端提供完整文件夹 CRUD 接口；扩展入口自然融入现有 UI 布局，不换肤 |
| FR-12 | 远程拉取后内存 Vault 热刷新 | 定时拉取或 `/api/sync/pull`、`/api/sync/push` 发生远端落盘变更 | 已解锁状态下立即以当前会话重载最新磁盘 Vault 至内存 | 无远端变更不重载；重载失败记录错误并阻止静默覆盖 |
| FR-13 | 写入非阻塞异步同步 | 任意条目/文件夹增删改请求 | 加密落盘后立即返回成功，Git commit/push 入后台串行队列异步执行 | 不得持 `vault.write()` 锁执行网络 Git；推送错误通过 `/api/sync/status` 暴露 |
| FR-14 | 本地 API 跨域收紧与解锁限流 | HTTP 请求来源与 `/api/unlock` 调用 | 仅放行 `chrome-extension://`、`moz-extension://` 及显式白名单 Origin；连续解锁失败超阈值返回 `429` | 限流状态由后端维护并带冷却时间；不依赖前端弹窗内存计数 |
| FR-15 | 过期会话定时清理与内存清零 | 会话超时或显式锁定 | 后台定时任务清理过期会话；有效会话数为 0 时清空内存 Vault；会话内敏感凭据采用可清零封装 | 静置无请求时，超时后 ≤ 60 秒内内存明文 Vault 必须被释放 |
| FR-16 | 可选系统钥匙串快捷解锁 | 设置中开启/关闭钥匙串开关，或解锁页点击快捷解锁 | 开启后解锁页提供「使用钥匙串解锁」按钮；关闭时清除钥匙串条目 | 默认关闭；未开启时钥匙串解锁接口返回 `403` |
| FR-17 | 后端列表过滤与扩展角标缓存 | `/api/items?domain=&folder_id=&search=` 与切标签角标更新 | 后端按参数精准过滤；扩展后台缓存当前会话条目并在变更/同步/锁定时失效 | 缓存命中时切标签不重复发起全量 `/api/items` 请求 |
| FR-18 | 单一 launchd 运维与免 sudo 安装 | 执行 `make release`、`make update`、`sfox service *` 与扩展构建 | macOS 仅保留 `launchd`，移除全部 `brew services` 分支；安装 `~/.local/bin/securefox` 并自动创建软链 `~/.local/bin/sfox`；扩展 manifest 版本与 `package.json`/`Cargo.toml` 同步 | Release 默认启用 `vendored-ssl`，0 外部 Homebrew 动态库依赖；全程免 `sudo` |
| FR-19 | 密码历史自动归档与查看 | 登录项改密保存（弹窗、网页更新提示或 CLI `edit item`） | 旧密码非空且与新密码不同时，自动追加 `{ password, lastUsedDate }` 至 `item.passwordHistory`（保留最近 5 条，倒序展示） | 兼容 Bitwarden JSON `passwordHistory` 字段；扩展详情页与 CLI `get item` 均支持查看与复制 |
| FR-20 | 服务异常与同步失败桌面通知 | 扩展检测到服务由在线转为离线，或后台同步连续失败达到阈值（2 次） | 触发系统/浏览器桌面通知说明故障原因与恢复建议，故障恢复后重置告警态 | 同一故障态在 30 分钟冷却窗口内最多通知 1 次；设置中可开关 |
| FR-21 | `bw` 风格 Verb-Noun CLI 指令树与真实实现 | 符合第 3 节指令树的全部子命令调用 | 全部命令（`init/unlock/lock/status/list/get/create/edit/delete/generate/import/export/sync/service/completion`）均具备真实可运行实现 | 彻底删除 `cli/src/commands/placeholder.rs`；恢复标准 `-V`/`--version`；`list items -t` 正确按类型过滤；`get totp` 使用真实密钥生成验证码 |
| FR-22 | CLI 洁净流输出与结构化模式 | 任意命令配合 `--format human|json`、`--raw`、`--no-color` | 移除全局末尾 `✓ Success`；结果数据仅写入 `stdout`，提示与错误仅写入 `stderr`；`get username/password/totp/uri` 与 `generate` 直接吐纯值（`-c` 复制时不打印明文） | 在管道/命令替换 `$(sfox get password github)` 中可直接消费，非 TTY 自动禁用 ANSI 颜色 |
| FR-23 | CLI 模糊匹配、交互消歧与默认遮罩 | `get/edit/delete item <query>` 及字段提取命令 | `<query>` 模糊匹配名称、用户名、域名与 ID；命中 1 条直接执行，多条命中时在 TTY 弹出交互选择，非 TTY 返回非零退出码并列候选 ID | `get item` 默认对密码字段遮罩显示，仅加 `--reveal` 时显示明文；`-c/--copy` 复制密码或 TOTP 后定时清空剪贴板 |
| FR-24 | CLI 会话复用（`login`/`logout`）与离线回退 | `sfox login` / `sfox logout` 及任意读写命令 | `login` 解锁本地服务并把 token 写入 `~/.securefox/session`（`0600`）；之后命令自动复用该 token 走本地 API（免重复输密码、与扩展实时一致）；`logout` 锁定服务并删除 token；无 token 或服务未运行时回退直读/写 `vault.sf`（需主密码） | token 文件权限必须为 `0600`；token 失效自动清除并回退密码提示；`SECUREFOX_PASSWORD` 仍可用于脚本；`vault verify` 只验证密码不建会话 |
| FR-25 | CLI 实时日志与 Shell 自动补全 | `sfox service logs [-n N] [-f]` 与 `sfox completion <shell>` | `logs` 输出 `service.log` 与 `service.err` 尾部并支持持续跟踪；`completion` 输出对应 Shell 补全脚本 | 支持 `zsh`、`bash`、`fish` 三种 Shell |

| FR-26 | 同步状态机与只读状态查询 | `sync status [--fetch]` | 返回 `state` ∈ `unconfigured`/`unknown`/`clean`/`local-ahead`/`remote-ahead`/`diverged`/`conflicted`/`error`，以及 `ahead`、`behind`、`dirty_files`、`last_sync_at`、`last_error`、`auto` | 默认**不得联网**，仅基于本地缓存引用计算 ahead/behind；仅 `--fetch` 时执行远端 fetch 更新跟踪引用。仓库级优先级：`conflicted` > `unconfigured` > `unknown` > `diverged` > `local-ahead` > `remote-ahead` > `clean`；`error` 由调用方在「上次同步失败且非 conflicted」时提升，故整体优先级为 `conflicted` > `error` > `unconfigured` > … |
| FR-27 | 同步执行 fail-fast、dry-run 与禁止强推 | `sync run/pull/push [--dry-run]` | `sync` 无子命令等价 `pull`；`sync run` 按 pull → 冲突检查 → push 顺序执行，任一步失败立即停止并返回非零，不执行后续步骤 | **禁止**在 pull 失败（网络/鉴权/冲突）时继续 push；**不提供 `--force`/`+refspec`，非快进推送一律失败并由 Git 保护兜底**；`--dry-run` 只计算将要发生的变更并在不联网、不修改工作区、不创建提交的前提下输出 |
| FR-28 | 冲突显式化与用户决策 | 合并出现冲突 | 不自动创建合并提交；将仓库置为 `conflicted` 态并保留冲突索引，报告冲突文件与建议命令 | 禁止沿用「静默采用远端版本」的隐式覆盖；`vault.sf` 为单文件加密库，任何冲突都视为整文件级冲突并须由用户显式选择 |
| FR-29 | 冲突解决命令与自动备份 | `sync resolve [--list|--theirs|--ours|--abort]` | `--list` 列冲突；`--theirs` 采用远端版本、`--ours` 保留本地版本；两者执行前均自动生成 `backups/vault-<ts>.sf`；`--abort` 回滚到本次合并前（`ORIG_HEAD`） | 解析完成后清除 `conflicted` 态；无冲突时返回明确提示并非零退出；备份失败必须中止解析，不得继续覆盖 |
| FR-30 | 同步记录、远端诊断与自动同步配置 | `sync log`、`sync remote [<url>|--unset|test]`、`sync auto [on [--interval]|off]`、`sync doctor` | `log` 输出最近同步提交（时间、动作、提交短哈希）；`remote test` 返回连通性/鉴权结论且不写本地库；`auto` 读/写 `config` 中的 `sync_config`（`enabled`、`mode`、`interval_seconds`）；`doctor` 输出逐项检查结果与修复建议 | `remote test` 属网络操作须显式调用；`auto off` 必须同时停止 API 服务内的周期拉取任务；`doctor` 只诊断不修改任何状态 |

| FR-31 | 状态枚举契约对齐 Bitwarden `bw status` | `status [--format json]`（CLI）与 `GET /api/status` | `status` 字段为固定枚举 `unconfigured` / `offline` / `locked` / `unlocked`，附 `last_sync`（ISO8601，未同步为 `null`）、`remote_url`、`vault_exists` | 枚举值与扩展四态一一对应；`--format json` 输出扁平对象，字段命名与 `bw status` 同构（`remoteUrl`/`lastSync`/`status`）以便脚本复用既有判断逻辑 |
| FR-32 | 写前对齐（pull-before-write） | 已解锁状态下任意写操作（条目/文件夹增删改） | 写入前若检测到 `behind > 0`，先拉取并对齐内存 Vault，再应用本次写入并提交 | 仅在 `sync auto` 开启时生效；拉取失败**不阻断本地写入**，降级为可能产生冲突并在 `/api/sync/status` 记录；对齐后必须重载内存 Vault 再应用变更，防止覆盖远端条目 |

## 5. 非功能需求

| NFR | 指标 | 阈值 | 测量方法 |
|---|---|---|---|
| NFR-01 启动探测开销 | 扩展打开弹窗判定状态所需后端请求数 | 1 次（`GET /api/status`） | DevTools Network 抓包核对 |
| NFR-02 写入响应性能 | 条目增删改 API P95 延迟（已配置远程 Git） | < 200ms | 模拟高延迟远端 Git 调用 `POST/PUT /api/items` 计时 |
| NFR-03 宿主页面零侵入 | 内联图标挂载前后 `<input>` 的 `parentElement` 引用 | 100% 不变 | React/Vue 测试页挂载卸载断言父节点一致 |
| NFR-04 内存安全清理 | 全部会话过期后内存中 Vault 残留时长 | ≤ 60 秒 | 短超时静置后检查 `/api/status` 返回 `locked: true` |
| NFR-05 凭据存储安全 | `chrome.storage.local` 明文密码数 & CLI 会话文件权限 | 0 & 仅限 `0600`（锁定时删除） | 检查 `storage.local` 键值与 `stat` 权限位 |
| NFR-06 构建可移植性与免特权 | 非系统动态库依赖数 & `make update` 所需 `sudo` 次数 | 0 & 0 | `otool -L` 校验 + 非特权环境跑通 `make update` |
| NFR-07 视觉与数据兼容性 | 核心 UI 配色/布局一致性 & 旧 `vault.sf` / Bitwarden 兼容 | 100% 兼容 | 视觉走查 + 现有 Vault 与含 `passwordHistory` 导入导出回归测试 |
| NFR-08 CLI 脚本洁净度 | `--format json` 输出 `jq` 解析成功率 & 字段直取杂音字符数 | 100% & 0 | 自动化测试解析 `stdout` 并断言无 ANSI/成功横幅 |

## 6. 验收判据

| AC | Given | When | Then |
|---|---|---|---|
| AC-01 | 本地服务已停止，用户存在历史密码库 | 打开扩展弹窗 | 仅发起 1 次 `/api/status` 探测即进入「本地服务未运行」离线页（含重试按钮与启动提示），绝不跳 `SetupView`，工具栏显示红色 `!` 角标 |
| AC-02 | 处于离线页或已解锁状态 | 启动服务后点「重试连接」；或带有效 token 请求 `GET /api/status` | 离线页自动恢复进入解锁/主界面；单次 `/api/status` 准确返回 `locked` 与 `session_valid` 且刷新会话，`/health` 路由不再存在 |
| AC-03 | 密码库已解锁，存在某站点登录项（名称与域名不同） | 打开扩展弹窗直接键入域名片段 | 自动聚焦搜索框，列表即时命中该登录项 |
| AC-04 | 密码库已解锁，当前页为匹配登录页 | 点击卡片「填充」按钮 vs 点击卡片标题区域 | 点「填充」直接填入网页表单并提示成功；点卡片标题区域进入详情页；页面无快捷键拦截 |
| AC-05 | 密码库为空 | 打开弹窗并点击「添加第一个密码」 | 打开新增项目弹窗，不出现「功能开发中」提示，全界面无英文通知 |
| AC-06 | 在弹窗打开已有登录项进入编辑态 | 点击密码框旁「生成密码」，生成并采用新密码后保存 | 新密码填入密码框、其他字段不丢失，保存后 Vault 更新 |
| AC-07 | React/Vue 登录页输入框父元素为 `position: static` | 触发内联图标显示与隐藏 | 输入框 `parentElement` 引用未变、布局无错位、控制台无 DOM 异常 |
| AC-08 | 两步登录站第 1 页仅邮箱框、第 2 页仅密码框 | 两页分别触发填充 | 两页均能识别并正确填入，提交表单可读取真实值 |
| AC-09 | 网页打开修改密码/注册表单（含新密码与确认密码框） | 点击内联图标选择「生成并填充强密码」 | 新密码框与确认密码框同时填入同一生成的强密码 |
| AC-10 | 在网页提交新账号或修改后的密码 | 提交完成且未命中完全一致已有条目 | 弹出保存（或更新）提示条；`chrome.storage.local` 无明文密码；点「此站点不再提示」后同站不再弹出 |
| AC-11 | 密码库含多个文件夹与收藏项 | 在扩展或通过 API 创建/重命名/删除文件夹、按文件夹/收藏筛选、切换某项收藏 | 视图与接口准确反映变更并持久化 |
| AC-12 | 服务已解锁，远端 Git 推送了新条目 | 触发拉取完成后，本地新增另一条目 | 远端拉取条目立即可见且未被本地新增覆盖，两条目同时存在 |
| AC-13 | 已配置高延迟远端 Git，密码库已解锁 | 调用 `PUT /api/items/:id` 修改条目 | HTTP 响应 < 200ms 返回；后台异步执行 push，失败原因可在 `/api/sync/status` 查到 |
| AC-14 | 任意普通网页（`https://evil.example`）访问 `127.0.0.1:8787`；或连续 5 次错误解锁 | 发起跨域请求或连续错误 `POST /api/unlock` | 恶意 Origin 被 CORS 拒绝；连续失败触发 `429 Too Many Requests` 与冷却提示 |
| AC-15 | 已解锁且设置短会话超时（如 5 秒） | 无任何请求静置超过超时 + 清理周期 | `/api/status` 返回 `locked: true`，旧 token 请求受保护接口返回 `401` |
| AC-16 | 默认安装状态 | 未开启钥匙串开关调快捷解锁接口；开启并授权后锁定再点快捷解锁；关闭开关 | 未开启返回 `403`；开启后一键解锁成功；关闭后钥匙串条目清除 |
| AC-17 | 密码库已解锁含 20 条记录 | 调用 `GET /api/items?domain=github.com&folder_id=xxx`；浏览器连续切 5 个标签 | API 仅返回匹配项；切标签角标复用缓存，不产生 5 次全量请求 |
| AC-18 | macOS 非特权环境（无 `/usr/local/bin/securefox`、无 `openssl@3`） | 执行 `make update`、`sfox service install/status/restart` 与扩展构建 | 全程免 `sudo`、`otool -L` 无 Homebrew 动态库、无 `brew services` 分支、`~/.local/bin/sfox` 软链可用、plist 指向 `~/.local/bin/securefox`、扩展版本与 `Cargo.toml` 一致 |
| AC-19 | 已有登录项密码为 `OldPass1`，用户连续修改为 `NewPass2`、`NewPass3` | 保存后在扩展详情页或 `sfox get item` 查看密码历史 | 按倒序展示 `NewPass2` 与 `OldPass1` 及其替换时间，支持查看与复制；超 5 条自动裁剪；导出 JSON 含 Bitwarden 兼容 `passwordHistory` |
| AC-20 | 服务原本在线后被停止，或远程 Git 持续不可达导致自动同步失败 2 次 | 探测发现离线或后台同步连续失败 | 发出 1 条明确桌面通知；30 分钟冷却期内不刷屏；恢复后再故障可重新触发 |
| AC-21 | 新 CLI 二进制已安装 | 执行 `sfox -V`、`sfox status --format json`、`sfox generate -l 24 --no-symbols`、`sfox create/edit/delete item`、`sfox get totp <q>`、`sfox create/edit/delete folder`、`sfox export` | 所有命令真实生效（仓库无 `placeholder.rs`），`get totp` 输出真实密钥对应验证码，`list items -t login` 正确按类型过滤，`create item -g` 正常生成并写入 |
| AC-22 | 在非 TTY 管道环境运行 CLI | 执行 `sfox generate`、`sfox get password <q>` 与 `sfox list items --format json | jq .` | `stdout` 仅包含纯值或合法 JSON，无 `✓ Success` 与 ANSI 转义符，退出码为 0 |
| AC-23 | 密码库存在 `GitHub Personal` 与 `GitHub Work` 两条登录项 | 执行 `sfox get item github`（TTY 与非 TTY）以及 `sfox get item "GitHub Personal"`（默认 vs `--reveal`） | 模糊匹配多条时 TTY 弹出交互选择、非 TTY 退出非零并列候选 ID；`get item` 默认密码遮罩，`--reveal` 才输出明文 |
| AC-24 | 演示库已通过 `sfox login` 解锁 | 无密码、无 TTY 执行 `sfox item list`；随后 `sfox logout` | `login` 后 token 文件权限 `0600`、服务变 unlocked；`item list` 不提示密码直接返回条目；`logout` 后 token 文件删除、服务变 locked |
| AC-25 | 本地服务已运行 | 执行 `sfox service logs -n 20` 与 `sfox completion zsh` | `logs` 正确展示 `service.log`/`service.err` 尾部内容；`completion zsh` 输出合法补全脚本 |

| AC-26 | 本地无远端配置 / 已配置但从未 fetch / 仅本地有提交 / 仅远端有提交 / 双方各有一个提交 | 依次执行 `sfox sync status`（不带 `--fetch`） | 依次返回 `unconfigured`、`unknown`、`local-ahead`、`remote-ahead`、`diverged`，且 `ahead`/`behind` 数值与 `git rev-list --count` 结果一致；全程无网络请求 |
| AC-27 | 远端 URL 不可达（DNS 失败或鉴权失败）且本地存在未推送提交 | 执行 `sfox sync` 与 `sfox sync run` | 返回非零退出码并报告失败类别（network/auth），**本地不产生新提交、远端未被推送**；再次执行 `sfox sync status` 显示 `error` 且 `last_error` 含原因 |
| AC-28 | 本地与远端同时修改了 `vault.sf`，三者不可快进合并 | 执行 `sfox sync pull` / `sfox sync run` | 命令以非零退出并报告 `conflicted` 与冲突文件；`git log` 中**不存在**新的合并提交；`vault.sf` 内容保持本地版本未被静默覆盖 |
| AC-29 | 仓库处于 `conflicted` 态 | 依次执行 `sfox sync resolve --list`、`--theirs`，随后在另一轮冲突中执行 `--ours`，以及 `--abort` | `--list` 正确列出冲突文件；`--theirs` 后本地文件等于远端版本且 `backups/` 新增带时间戳备份；`--ours` 后本地版本保留且同样有备份；`--abort` 后工作区回到合并前提交；解析后 `sync status` 不再是 `conflicted` |
| AC-30 | 已配置远端 | 执行 `sfox sync log --limit 3 --format json`、`sfox sync remote`、`sfox sync remote test`、`sfox sync auto on --interval 300`、`sfox sync auto`、`sfox sync doctor` | `log` 输出 3 条合法 JSON 记录；`remote` 显示 URL 与分支；`remote test` 在断网时返回鉴权/网络失败、联网时返回成功且本地 `.git` 无新增引用；`auto on` 后 `auto` 显示 `enabled=true interval=300`，且 API 服务周期任务按 300 秒运行；`doctor` 输出逐项检查结果且不修改任何文件 |

| AC-31 | CLI 与本地服务均可查状态 | 分别执行 `sfox status --format json` 与 `curl -s 127.0.0.1:8787/api/status` | 两者 `status` 字段取值为 `unconfigured`/`offline`/`locked`/`unlocked` 之一；`lastSync` 在从未同步时为 `null`、同步后为 ISO8601；`jq -r .status` 可直接用于脚本分支 |
| AC-32 | 已开启 `sync auto` 且远端领先 1 个提交，本地内存 Vault 已解锁 | 在本地新增 1 个条目 | 写入前自动拉取对齐（远端条目出现在本地列表），本次新增提交基于对齐后的树；最终 `sfox sync status` 为 `clean`，两地的条目集合一致，无需人工冲突处理 |

## 7. 追溯矩阵

| PRD | FR | AC | Design | TC |
|---|---|---|---|---|
| PRD-01 | FR-01, FR-02 | AC-01, AC-02 | DESIGN-SECUREFOX-001 §5.1, §3.3 | TC-01, TC-02 |
| PRD-02 | FR-03, FR-04, FR-05 | AC-03, AC-04, AC-05 | DESIGN-SECUREFOX-001 §3.3 | TC-03, TC-04, TC-05 |
| PRD-03 | FR-06 | AC-06 | DESIGN-SECUREFOX-001 §3.3 | TC-06 |
| PRD-04 | FR-07, FR-08 | AC-07, AC-08 | DESIGN-SECUREFOX-001 §2.1, §3.3 | TC-07, TC-08 |
| PRD-05 | FR-12, FR-13 | AC-12, AC-13 | DESIGN-SECUREFOX-001 §2.2, §4.2 | TC-12, TC-13 |
| PRD-06 | FR-10, FR-14, FR-15 | AC-10, AC-14, AC-15 | DESIGN-SECUREFOX-001 §4.1, §5.2 | TC-10, TC-14, TC-15 |
| PRD-07 | FR-09, FR-10 | AC-09, AC-10 | DESIGN-SECUREFOX-001 §3.3 | TC-09, TC-10 |
| PRD-08 | FR-11 | AC-11 | DESIGN-SECUREFOX-001 §3.3, §5.1 | TC-11 |
| PRD-09 | FR-02, FR-16 | AC-01, AC-16 | DESIGN-SECUREFOX-001 §5.1, §3.3 | TC-01, TC-16 |
| PRD-10 | FR-17 | AC-17 | DESIGN-SECUREFOX-001 §5.1, §4.3 | TC-17 |
| PRD-11 | FR-18 | AC-18 | DESIGN-SECUREFOX-001 §3.4, §6 | TC-18 |
| PRD-12 | FR-19 | AC-19 | DESIGN-SECUREFOX-001 §4.1 | TC-19 |
| PRD-13 | FR-20 | AC-20 | DESIGN-SECUREFOX-001 §4.3 | TC-20 |
| PRD-14 | FR-21, FR-22, FR-23, FR-24, FR-25 | AC-21, AC-22, AC-23, AC-24, AC-25 | DESIGN-SECUREFOX-001 §2.4, §5.3 | TC-21, TC-22, TC-23, TC-24, TC-25 |
| PRD-15 | FR-26, FR-27, FR-28, FR-29, FR-30 | AC-26, AC-27, AC-28, AC-29, AC-30 | DESIGN-SECUREFOX-001 §4.2, §5.4 | TC-26, TC-27, TC-28, TC-29, TC-30 |
| PRD-16 | FR-31, FR-32 | AC-31, AC-32 | DESIGN-SECUREFOX-001 §2.5, §4.2 | TC-31, TC-32 |

## 8. 未决项

- 无；v0.5 规格已冻结。
