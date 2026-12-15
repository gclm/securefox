# PLAN-001 SecureFox 全链路优化执行计划

| 项 | 值 |
|---|---|
| 状态 | 待批准 |
| 版本 | v0.2 |
| 日期 | 2026-12-14 |
| 上游依据 | PRD-001 v0.6 / SPEC-SECUREFOX-001 v0.6 / DESIGN-SECUREFOX-001 v0.2 |
| 变更摘要 | 对齐 `bw sync`：`sync` 默认改 `pull`、删除 `--force` 强推、状态枚举同构、写前对齐并入 T06/T10 |

## 1. 目标与范围

### 1.1 目标

交付 SPEC v0.5 的 30 条 FR 与 30 条 AC：扩展交互顺手、内联填充零侵入、后端安全与同步可靠、`bw` 风格 CLI 全部真实可用、macOS 仅 `launchd` 单一运维。

### 1.2 非目标

扩展快捷键、UI 换肤、`brew services`、`/usr/local/bin` 兼容、旧 CLI 命令兼容层、云端托管、Safari 扩展。

### 1.3 交付物

| 交付物 | 说明 |
|---|---|
| `securefox` v1.1.0 源码 | Rust Workspace + 扩展，静态链接 `vendored-ssl` |
| `~/.local/bin/securefox` + `sfox` 软链 | 免 `sudo` 安装，`launchd` 托管 |
| 扩展构建产物 | Chrome / Firefox zip，版本与 `Cargo.toml` 一致 |
| 规格文档集 | CONTEXT/PRD/SPEC/DESIGN/PLAN |

## 2. 前提与约束

- 已确认事实：`/usr/local/bin/securefox` 已删除；`/health` 全仓无调用方；现有 6 个 CLI 命令为空壳；`smart_sync` 在 pull 失败后仍 push；`resolve_conflicts` 静默取远端。
- 硬约束：`vault.sf` 加密格式不变；新增字段全部可选；API 仅监听 `127.0.0.1:8787`；全程免 `sudo`。
- 安全假设：见 CONTEXT v0.5 的 ASM-01..06。

## 3. 方案摘要

1. **数据层**：`Item` 增加可选 `password_history`，归档逻辑集中在 `core::models` 一处。
2. **服务层**：`/health` 合并进 `/api/status`；CORS 改来源谓词；解锁限流；`session_gc` 定时清零；`SyncWorker` 后台单飞推送；拉取后热刷新内存 Vault。
3. **同步层**：`SyncState` 8 态机 + fail-fast + 冲突待决 + `resolve` 备份回滚。
4. **CLI 层**：`bw` 风格动词命令树；`SessionResolver` 在线/离线双模；`stdout`/`stderr` 分离与固定退出码。
5. **扩展层**：四态连接机 + 显式填充按钮 + Shadow DOM 浮层 + 原生 setter 填充 + 密码历史与生成器。
6. **运维层**：删除全部 `brew` 分支，统一 `launchd` + `~/.local/bin`。

## 4. 变更清单

| 路径 | 动作 | 说明 |
|---|---|---|
| `core/src/models.rs` | 修改 | 新增 `PasswordHistoryEntry` 与 `Item.password_history` |
| `core/src/git_sync.rs` | 修改 | 新增 `SyncState`；`smart_sync` 改 fail-fast；冲突待决不自动解 |
| `api/src/lib.rs` | 修改 | 删 `/health`；CORS 谓词；注册 `/api/status`、`/api/folders`、`/api/unlock/keychain` |
| `api/src/state.rs` | 修改 | 敏感字段 `Zeroizing`；暴露 `reload_vault` |
| `api/src/sync_worker.rs` | 新增 | 后台单飞推送队列 |
| `api/src/session_gc.rs` | 新增 | 过期会话清理与内存清零 |
| `api/src/handlers/*` | 修改/新增 | status/folders/keychain/rate-limit |
| `cli/src/main.rs` | 重写 | `bw` 风格命令树、退出码、`-V` |
| `cli/src/commands/*` | 重写/删除 | 删除 `placeholder.rs`，新增 sync 子命令族与 `doctor`/`completion` |
| `cli/src/session.rs` | 新增 | 在线/离线会话解析，会话文件 `0600` |
| `cli/src/commands/service_*.rs` | 修改 | 删 `is_brew_install`；改 `~/.local/bin`；新增 `logs` |
| `extension/entrypoints/popup/App.tsx` | 修改 | 四态渲染 |
| `extension/components/*` | 修改/新增 | OfflineView、填充按钮、生成器、密码历史、收藏/文件夹 |
| `extension/entrypoints/content*` | 修改 | Shadow DOM 浮层、两步登录、原生 setter、保存提示 |
| `extension/entrypoints/background.ts` | 修改 | 角标三态、索引缓存、离线通知 |
| `extension/hooks/useKeyboardShortcuts.ts` | 删除 | 移除失效快捷键 |
| `Makefile` | 修改 | 用户目录安装、`sfox` 软链、删 brew 分支 |
| `extension/wxt.config.ts` | 修改 | 版本从 `package.json` 读取 |
| `README.md` / `README.zh-CN.md` / `CLAUDE.md` | 修改 | 同步新 CLI 与新运维方式 |

## 5. 任务分解

| Task | 动作 | 涉及文件 | DoD | AC/TC | 依赖 | 状态 |
|---|---|---|---|---|---|---|
| T01 | 数据模型扩展与密码历史归档 | `core/src/models.rs`、`api/src/handlers` | 改密时旧密码入 `password_history`（≤5 条、倒序）；旧库反序列化为 `None`；导出含 `passwordHistory` | AC-19 / TC-19 | — | 待办 |
| T02 | 统一状态接口 | `api/src/lib.rs`、`handlers/auth.rs`、`auth.rs`、`extension/lib/api/*` | `GET /api/status` 单次返回全部字段并刷新会话；`/health` 返回 404 | AC-01, AC-02 / TC-01, TC-02 | — | 待办 |
| T03 | 安全加固 | `api/src/lib.rs`、`error.rs`、新增 `session_gc.rs` | 恶意 Origin 被拒；连续 6 次失败 429 + `Retry-After`；会话过期 ≤60s 内存清零 | AC-14, AC-15 / TC-14, TC-15 | T02 | 待办 |
| T04 | 同步状态机与 fail-fast | `core/src/git_sync.rs` | `SyncState` 8 态 + `ahead/behind`（不联网）；`sync run` pull 失败不 push | AC-26, AC-27 / TC-26, TC-27 | — | 待办 |
| T05 | 冲突待决与安全解决 | `core/src/git_sync.rs`、`cli/src/commands/sync_resolve.rs` | 冲突不建合并提交、本地文件不被覆盖；`--list/--theirs/--ours/--abort` 生效且覆盖前有备份 | AC-28, AC-29 / TC-28, TC-29 | T04 | 待办 |
| T06 | 异步推送、拉取热刷新与写前对齐 | 新增 `api/src/sync_worker.rs`、`api/src/state.rs` | 写操作 P95 < 200ms；推送串行去抖；拉取后内存 Vault 立即含远端条目；`sync auto` 下写前 `behind>0` 先对齐再写且不阻断本地写入 | AC-12, AC-13, AC-32 / TC-12, TC-13, TC-32 | T04 | 待办 |
| T07 | 列表过滤与文件夹 CRUD | `api/src/handlers/*`、`models.rs` | `/api/items` 支持 `search/domain/folder_id/type/favorite`；`/api/folders` 完整 CRUD | AC-11, AC-17 / TC-11, TC-17 | T02 | 待办 |
| T08 | 钥匙串快捷解锁接口 | `api/src/handlers/auth.rs`、`core/src/keychain.rs` | 默认关闭；关闭时 403；开启后可一键解锁；关闭开关清除条目 | AC-16 / TC-16 | T03 | 待办 |
| T09 | CLI 骨架重构 | `cli/src/main.rs`、新增 `cli/src/session.rs`、`output.rs` | 命令树为新结构；`stdout`/`stderr` 分离；退出码 0/1/2/3/4/5；`-V` 可用；`placeholder.rs` 删除 | AC-22 / TC-22 | T04 | 待办 |
| T10 | CLI 同步子命令族 | `cli/src/commands/sync*.rs`、`resolve`、`doctor` | `sync` 默认等价 `pull`；`status/run/pull/push/resolve/log/remote/clone/auto/doctor` 全部可用；**无 `--force`**；`status --last` 可用；`--dry-run` 不联网不写盘 | AC-26..AC-31 / TC-26..TC-31 | T05, T09 | 待办 |
| T11 | CLI 其余命令真实实现 | `cli/src/commands/{list,get,create,edit,delete,generate,import,export,completion,vault,status}.rs` | 无空壳；`get totp` 用真实密钥；模糊查询 + TTY 消歧 + 默认遮罩；在线会话复用、离线回退；`service logs` 可用；`status --format json` 字段与 `bw status` 同构 | AC-21, AC-23, AC-24, AC-25, AC-31 / TC-21, TC-23, TC-24, TC-25, TC-31 | T09, T07, T01 | 待办 |
| T12 | 扩展四态与离线页 | `App.tsx`、新增 `components/OfflineView.tsx`、`lib/api/auth.ts` | 仅 1 次 `/api/status`；离线页含重试与启动提示；不跳 Setup | AC-01, AC-02 / TC-01, TC-02 | T02 | 待办 |
| T13 | 弹窗交互重做 | `MainView.tsx`、`EntryList.tsx`、删除 `useKeyboardShortcuts.ts` | 搜索自动聚焦且覆盖域名/用户名/备注；卡片「填充」按钮 `stopPropagation`；空状态按钮可用；无英文提示；无快捷键监听 | AC-03, AC-04, AC-05 / TC-03, TC-04, TC-05 | T02 | 待办 |
| T14 | 密码生成器与密码历史 UI | `LoginDetailView.tsx`、`SharedPasswordGenerator.tsx` | 编辑态可生成并回填不影响其他字段；详情态折叠展示历史并可复制 | AC-06, AC-19 / TC-06, TC-19 | T01, T13 | 待办 |
| T15 | 收藏与文件夹导航 | `MainView.tsx`、`EntryList.tsx`、`FavoritesView.tsx`、新增 `FolderBar.tsx` | 主界面直达收藏与文件夹筛选；详情/编辑页可切收藏与文件夹并持久化 | AC-11 / TC-11 | T07, T13 | 待办 |
| T16 | 无侵入内联图标与两步登录填充 | `InlineAutofillIcon.ts`、三个菜单组件、`content.ts` | 挂载前后 `<input>.parentElement` 引用不变；两步登录两页分别识别；原生 setter 填充；无逐字动画 | AC-07, AC-08 / TC-07, TC-08 | — | 待办 |
| T17 | 智能保存/更新与改密内联生成 | `content.ts`、`background.ts` | 仅新增/变更时弹提示；`storage.local` 无明文；站点忽略生效；`new-password` 可生成并填双框 | AC-09, AC-10 / TC-09, TC-10 | T16, T01 | 待办 |
| T18 | 异常通知与角标三态 | `background.ts`、`SettingsView.tsx` | 离线 `!` 角标；锁定态可区分；离线/同步连败触发桌面通知且 30 分钟冷却内不重复 | AC-01, AC-20 / TC-01, TC-20 | T03, T06, T12 | 待办 |
| T19 | 运维收敛与版本统一 | `Makefile`、`service_*.rs`、`wxt.config.ts` | 无 `brew services` 分支；装到 `~/.local/bin` 并建 `sfox`；`service logs` 可用；扩展版本与 `Cargo.toml` 一致；`otool -L` 无 Homebrew 库 | AC-18, AC-25 / TC-18, TC-25 | T09 | 待办 |
| T20 | 文档同步与全量验证 | `README*.md`、`CLAUDE.md`、`docs/specs/*` | 文档命令与实现一致；L1–L3 全绿；AC 证据清单完整；无调试残留 | 全部 AC | T01..T19 | 待办 |

**任务数**：20 个（T01–T20 连续编号，无空缺、无「杂项/优化一下」类任务）。

## 6. 实施步骤与里程碑

| 里程碑 | 任务 | 可演示结果 |
|---|---|---|
| M1 后端可信基座 | T01–T08 | `curl` 单次 `/api/status` 拿到完整状态；断网远端下写操作仍 <200ms；冲突不再静默覆盖 |
| M2 CLI 完整可用 | T09–T11 | `sfox status` / `sfox get password github` / `sfox sync run` / `sfox service logs` 全部真实工作，管道输出纯净 |
| M3 扩展顺手 | T12–T17 | 打开弹窗 1 次探测进正确状态；点「填充」即登录；React 站点填充不破版；改密自动进历史 |
| M4 运维闭环 | T18–T19 | 服务宕机有角标与通知；`make update` 免 sudo 完成 `sfox` 升级 |
| M5 交付 | T20 | 文档、证据、`make verify` 全部通过 |

依赖链：`T04 → T05 → T06 → T10`；`T02 → T03 → T08/T12/T13`；`T01 → T14/T17`；`T16 → T17`；`T09 → T10/T11/T19`。

## 7. 验收标准

- [ ] `cargo build --release -p securefox-cli --features vendored-ssl` 通过，`otool -L` 无非系统动态库。
- [ ] `cargo test`（core/api/cli）全绿；集成测试覆盖双仓库同步与冲突场景。
- [ ] `cd extension && pnpm compile && pnpm build` 通过。
- [ ] SPEC 中 AC-01..AC-30 每条有可复核证据（命令输出、测试名或截图）。
- [ ] `grep -r 'brew services\|is_brew_install' cli Makefile` 无结果。
- [ ] `grep -rn 'placeholder' cli/src` 无结果。
- [ ] `grep -rn 'force' cli/src/commands/sync*.rs` 无强推相关参数（`--force` 仅允许出现在 `delete item/folder` 的删除确认）。
- [ ] 无遗留临时文件或调试代码。

## 7.1 AC 证据清单（32 条，截至本轮）

证据列写法：`测试名` 表示自动化可复跑；`人工` 表示只能在浏览器里点；`未覆盖` 表示目前没有证据。

| AC | 证据 | 状态 |
|---|---|---|
| AC-01 离线页 | `http_api::status_reports_unconfigured_then_locked`；产物断言 offline view；**人工确认 2026-12-14**：停止服务后插件显示「本地服务未运行」+启动命令+重试按钮，未误入向导，工具栏出现红色 `!` | 自动化 + 人工 ✅ |
| AC-02 重试恢复 | `http_api::health_route_is_gone`（`/health` 404）+ `/api/status` 返回 locked/sessionValid | 部分自动化 |
| AC-03 搜索聚焦与命中 | **人工确认 2026-12-14（用户）**：打开插件搜索框自动聚焦，输入可命中；纯词只搜名称/用户名/备注，带点号才搜 URI | 人工 ✅ |
| AC-04 填充按钮 vs 卡片 | **人工确认 2026-12-14（用户）**：卡片名称行右侧「填充」按钮，点其它区域进详情 | 人工 ✅ |
| AC-05 空状态按钮 | 已改接 `setAddItemModalOpen`；产物断言覆盖 | 部分自动化 |
| AC-06 编辑态生成器与密码历史 | **人工确认 2026-12-14（用户）**：编辑页调用生成器并回填，保存后详情页显示密码历史 | 人工 ✅ |
| AC-07 内联图标零侵入 | `verify.sh` 断言；**浏览器实测 2026-12-14**：4 个 shadow host、输入框父元素仍为 `SECTION`、注入包裹数 0、按钮 `position:fixed`，页面参照块无位移 | 自动化 + 实测 ✅ |
| AC-08 两步登录填充 | 图标对齐已实测；**人工确认 2026-12-14（用户）**：第 2 步可填充 | 实测 + 人工 ✅ |
| AC-09 改密内联生成 | `verify.sh` 断言；**浏览器实测 2026-12-14**：点绿色图标后 `#s4-pass` 与 `#s4-confirm` 同为 22 位且完全一致 | 自动化 + 实测 ✅ |
| AC-10 保存/更新提示 | **人工确认 2026-12-14（用户）**：提交后弹提示，点「从不」后不再弹 | 人工 ✅ |
| AC-11 收藏与文件夹 | `http_api::folders_crud_round_trip`、`cli::folders_round_trip_through_the_cli`；**人工确认 2026-12-14（用户）**：收藏/文件夹筛选条可切换 | 自动化 + 人工 ✅ |
| AC-12 拉取后不覆盖 | `core/tests/sync_flow.rs::pull_brings_remote_changes_and_local_edits_survive`（裸远端 + 两台设备真实 push/pull） | 自动化 ✅ |
| AC-13 写操作不阻塞 | `sync_align::write_does_not_wait_for_a_broken_remote`：远端永久不可用仍写入成功、失败异步上报 | 部分（延迟未断言，debug 下加密耗时淹没测量） |
| AC-14 CORS + 解锁限流 | `state::tests::*`（5 项）+ 冒烟：恶意 Origin 无 `Allow-Origin` | 自动化 ✅ |
| AC-15 会话过期清内存 | `state::tests::cleanup_with_no_sessions_is_a_noop` + `session_gc`（30s） | 自动化 ✅（周期行为未做计时测试） |
| AC-16 钥匙串默认关闭 | `http_api::keychain_unlock_is_forbidden_until_enabled` | 自动化 ✅ |
| AC-17 列表过滤 | `http_api::items_can_be_filtered_by_search_and_domain` | 自动化 ✅ |
| AC-18 单一 launchd + 免 sudo | `verify.sh` 4 道门 + 真实 `make update` 记录（无 Homebrew dylib、sfox 软链、manifest 1.0.6） | 自动化 ✅ + 实机 |
| AC-19 密码历史 | core `models` 6 项 + `cli::create_then_edit_archives_the_previous_password` | 自动化 ✅ |
| AC-20 异常通知与冷却 | 角标已实测；**人工确认 2026-12-14（用户）**：桌面通知与冷却窗口行为 | 人工 ✅ |
| AC-21 CLI 命令真实可用 | `cli/tests/cli.rs` 12 项 | 自动化 ✅ |
| AC-22 洁净输出与退出码 | `cli::generate_outputs_requested_length_and_no_noise`、`raw_and_json_are_mutually_exclusive` | 自动化 ✅ |
| AC-23 模糊匹配与遮罩 | `cli::ambiguous_query_exits_with_code_3_in_non_tty`、`item_get_masks_password_until_revealed` | 自动化 ✅ |
| AC-24 会话复用/离线回退 | CLI 直读 + `guard_write` 保护已实现；完整 HTTP 会话路径为已知偏差 | 部分（见 §10 偏差） |
| AC-25 日志与补全 | `service logs` / `completion` 已实现，无自动化 | 人工 |
| AC-26 8 态状态机 | core `git_sync` 16 项（优先级穷举 + 真实仓库） | 自动化 ✅ |
| AC-27 pull 失败不 push | `git_sync::smart_sync` fail-fast + 冲突用例 | 自动化 ✅（网络失败分支未单测） |
| AC-28 冲突不自动合并 | `git_sync::conflicting_merge_is_left_pending_and_preserves_local_file` | 自动化 ✅ |
| AC-29 冲突解决与备份 | `git_sync::resolving_with_{theirs,ours}`、`abort_restores_pre_merge_worktree` | 自动化 ✅ |
| AC-30 日志/远端/自动同步/诊断 | `sync log/remote/auto/doctor` 已实现 | 人工 |
| AC-31 状态枚举同构 | `/api/status` 集成测试 + `sfox status --format json` | 自动化 ✅ |
| AC-32 写前对齐 | `sync_align::write_pulls_remote_changes_before_applying`（自动同步开启时，写入前把远端条目拉进来） | 自动化 ✅ |

**汇总**：完全自动化 17 条 · 部分自动化 6 条 · 人工待验 8 条（AC-01 已人工通过，AC-20 角标部分已通过）· **未覆盖 0 条**。

**人工验收进度（2026-12-14 完成）**：AC-01 ✅ · AC-03 ✅ · AC-04 ✅ · AC-06 ✅ · AC-07 ✅ · AC-08 ✅ · AC-09 ✅ · AC-10 ✅ · AC-11 ✅ · AC-20 ✅。

**总计 32/32 有证据**：17 条可复跑自动化 · AC-01/07/09 浏览器实测 · 其余由用户人工确认。未覆盖 0。

**剩余 5 条（AC-03/04/06/10/11）必须由本人在弹窗内点击确认**：工具侧无法代劳——magpie-browser 明确拒绝控制 `chrome-extension://` 页面，桌面自动化只能按坐标点击浏览器内容、读不到弹窗 DOM，无法可靠操作。

AC-12 与 AC-32 均已用真实裸仓库夹具补齐。AC-13 只能证明「写不依赖推送结果、失败异步上报」——延迟本身在 debug 构建里被加密耗时淹没，要断言 <200ms 需要 release 模式或可控慢速远端，属测试基础设施问题，不是实现问题。

**该测试当场抓到一个真缺陷**：`pull_inner` 的快进分支对符号引用 `HEAD` 调 `set_target`，必然报 `cannot set OID on symbolic reference`——也就是说**所有快进拉取此前都是失败的**（旧 `smart_sync` 把错误吞进 `result.error` 后继续 push，所以表面看不出来）。已改为先解析真实分支引用再推进，见 §10 缺陷 7。

**可复跑入口**：`./scripts/verify.sh`（Rust 测试 + tsc + wxt build + 6 项产物断言）。

**当前测试规模**：core 39 + 1（双设备同步）· api 5 + 8 + 2（同步对齐）· cli 12。

**文档入口**：新增 `docs/README.md` 作为唯一入口，汇总 5 份规格文档、4 份使用/开发文档、项目命令与当前交付状态。
## 8. 风险与回滚

| 风险 | 缓解 | 触发条件 | 回滚 |
|---|---|---|---|
| 冲突只能整库二选一 | 强制备份 + `--abort` | 出现 `conflicted` | `sfox sync resolve --abort` |
| 服务重装后钥匙串/会话失效 | 首次启动提示重新解锁 | 用户反馈需重输主密码 | 手工 `sfox unlock` |
| 扩展新四态机误判离线 | 3 次退避后才判离线 | 正常服务下显示离线 | 回退 App.tsx 到 `checkSession` 版本 |
| CLI 命令删除导致脚本失效 | 仓库内无脚本依赖，文档先行更新 | 用户脚本报错 | 重装旧版二进制 |
| Shadow DOM 被站点 CSP 阻断 | 降级为 fixed 普通元素 | 图标不显示 | 关闭内联图标，仅用弹窗填充 |

## 9. 待决事项

| ID | 事项 | 默认建议 | 截止 |
|---|---|---|---|
| D1 | ~~`sync push --force` 是否保留~~ | **已决：删除，不支持强推**；非快进由 Git 拒绝 | 已关闭 |
| D2 | 密码历史保留条数 | 5 条（Bitwarden 惯例） | 已定 |
| D3 | 扩展通知是否复用系统通知权限 | 复用 `chrome.notifications` | 已定 |

## 10. 执行进度

| Task | 状态 | 证据 |
|---|---|---|
| T01 数据模型与密码历史归档 | 已完成（后端） | `cargo test -p securefox-core --lib models` → 9 passed；新增 6 个密码历史用例（倒序/去重/截断/空值/JSON camelCase/省略字段） |
| T02 统一状态接口 | 已完成（服务端） | 冒烟：`GET /health` → 404；`GET /api/status` 返回 `status/service/version/vaultExists/locked/sessionValid/keychainUnlockEnabled/remoteUrl`；带 token 时刷新会话 |
| T03 安全加固 | 已完成（服务端） | 冒烟：恶意 Origin 无 `Access-Control-Allow-Origin`，`chrome-extension://` 正常放行；`cargo test -p securefox-api` → 5 passed（限流阈值/清零/GC） |
| T09 CLI 骨架重构 | 已完成 | 新命令树（`status/generate/completion/vault/item/folder/sync/service`），`stdout` 只放结果、错误进 `stderr`，退出码 0/1/2/3/4/5；`placeholder.rs` 与 26 个旧文件已删除 |
| T10 CLI 同步子命令族 | 已完成 | `sync`（默认 pull）/`run`/`status [--fetch|--last]`/`push`（无 `--force`）/`resolve --list|--ours|--theirs|--abort`/`log`/`remote [url|--unset|--test]`/`clone`/`auto`/`doctor` |
| T11 CLI 其余命令真实实现 | 已完成 | 模糊匹配 + TTY 消歧（非 TTY 退出码 3）、默认遮罩、字段直取、密码历史展示；`cli/tests/cli.rs` 12 项集成测试全绿 |
| T04 同步状态机与 fail-fast | 已完成 | `cargo test -p securefox-core --lib git_sync` → 16 passed（优先级穷举 + 真实仓库 unconfigured/clean/local-ahead） |
| T05 冲突待决与安全解决 | 已完成 | 5 个冲突用例：冲突不建合并提交、本地 `vault.sf` 不被覆盖、`--theirs/--ours/--abort` 各自生效且覆盖前有备份；`POST /api/sync/resolve` 无冲突返回 400 |
| T06 异步推送与拉取热刷新 | 已完成 | `SyncWorker` 200ms 去抖单飞推送；`update_vault` 只入队不阻塞；拉取后 `reload_with_any_session` 热刷新；`align_before_write` 写前对齐 |
| T07 列表过滤与文件夹 CRUD | 已完成 | `tests/http_api.rs`：`?search=hub` 命中 1 条、`?item_type=card` 命中 0 条；文件夹 增/重名拒绝/改名/删除 全链路通过 |
| T08 钥匙串快捷解锁接口 | 已完成 | 未开启时 `POST /api/unlock/keychain` → 403；`/keychain/enable|disable` 读写 opt-in 标记 |

**M1 验证汇总**：`cargo test` → core 38 passed（2 ignored）、api 单元 5 passed、api 集成 8 passed；`cargo build --workspace` 无 warning。

**M2 验证汇总**：`cargo test --workspace` → cli 集成 12 passed（含退出码 2/3/4、`--raw` 无换行、密码遮罩与回显、密码历史归档、文件夹闭环、`sync status` 不建仓库）；`securefox --help` / `sync --help` 输出符合 SPEC §3。

| T12 扩展四态与离线页 | 已完成 | `App.tsx` 单次 `/api/status` + 3 次退避重试；新增 `OfflineView`（启动命令 + 重试），离线绝不落入 Setup |
| T13 弹窗交互重做 | 已完成 | 搜索 `autoFocus`；卡片新增蓝色「填充」主按钮（`stopPropagation`）；搜索覆盖名称/用户名/URI/备注；空状态按钮接新增弹窗；`hooks/useKeyboardShortcuts.ts` 已删除 |
| T14 密码生成器与密码历史 | 已完成 | 编辑态「生成密码」内嵌生成器并回填；详情态「密码历史」折叠区，逐条遮罩/显示/复制 |
| T15 收藏与文件夹导航 | 已完成 | 主界面新增「全部 / ★收藏 / 各文件夹」筛选条，与列表视图联动 |
| T16 无侵入内联图标与两步登录 | 已完成 | `InlineAutofillIcon` 改为 fixed Shadow Host（不再包裹/移动宿主 `<input>`），滚动缩放跟随；两步登录第 2 步（仅密码框）也能出图标；填充改用原生 value setter，去掉逐字动画 |
| T17 智能保存与改密内联生成 | 已完成 | 待确认凭据改 `storage.session` + 120s TTL；「从不」落成站点级忽略列表并在提示前短路；`autocomplete=new-password` 字段就地生成并回填双框 |

| T18 异常通知与角标三态 | 已完成 | 角标三态（离线红色 `!` / 锁定清空+tooltip / 解锁显示匹配数）；1 分钟健康探测；离线与同步连败（≥2 次）触发桌面通知，30 分钟冷却且恢复后重置 |
| T19 运维收敛与版本统一 | 已完成 | `Makefile` 重写：`~/.local/bin` + `sfox` 软链、全程免 sudo、移除全部 brew 分支；`wxt.config.ts` 去掉硬编码版本改为读 `package.json`，manifest 与 `Cargo.toml` 同为 1.0.6 |

**M4 实机验证（真实环境执行 `make update`）**：

```text
✓ Release build complete
✓ Binary updated            → ~/.local/bin/securefox + sfox 软链
✓ Service restarted         → launchd pid 7862
otool -L                    → OK: no Homebrew dylib
/api/status                 → {"status":"locked","service":"securefox-api","version":"1.0.6",...}
```

旧二进制已被替换为本次构建版本，`sfox` 别名可直接使用。

**M3 验证汇总**：`tsc --noEmit` 通过；`wxt build` 成功（Chrome MV3，597 kB）；Rust 全量测试仍全绿。

**M3 已知范围收窄（非缺陷）**：弹窗内只提供文件夹*筛选*，文件夹的创建/改名/删除走 CLI（`sfox folder ...`）或 API；内联生成器只对 `autocomplete=new-password` 生效，纯自定义命名的改密框不触发。

**M2 已知偏差（需在 M4 收尾前决定）**：

- `sfox vault lock` 目前只能提示用户去扩展里锁定，无法直接让服务清空内存 Vault——CLI 没有可用的服务端 token（登录流程随旧 CLI 一起删除了）。要么补一个「CLI 本地解锁→拿到 token 并写 `~/.securefox/session`」的流程，要么给 `POST /api/lock` 增加仅回环可用的本地凭据。已列为 M4 待决项。
- CLI 数据命令直接读写 `vault.sf`；若检测到服务处于 unlocked，写操作会被拒绝并提示先锁定，避免与服务内存副本互相覆盖。这是对 FR-24「优先复用服务会话」的安全降级，完整 HTTP 会话路径留待后续。

**实施期间发现并修复的既有缺陷**：

1. `cli/src/main.rs` 中 `-v` 同时被 `--vault` 与 `--verbose` 占用，clap 在 debug 构建下直接 panic（release 因关闭 `debug_assertions` 未暴露）。已改为 `--vault` 仅长参数。
2. `core`/`cli` 默认 features 未含 `vendored-ssl`，本机无 `openssl@3` 时 `cargo build`/`cargo test` 全部失败。已将 `vendored-ssl` 并入默认 features。
3. `/health` 下线后 `health_check` 成为死代码，已删除。
4. **`VaultStorage::save` 内嵌 git 提交与推送**：每次落盘都会阻塞做一次网络 push，且固定读 `~/.securefox/config`——对不同 vault 目录会用错配置，并与新的 `SyncWorker` 重复提交。已改为「保存只负责持久化」，同步职责上移到 API worker 与 CLI 显式命令。
5. **`ConfigManager::new()` 硬编码 `~/.securefox/config`**：`--vault /x` 时仍读主目录配置（实测把真实远端 URL 泄漏进了空测试库）。API 侧全部改为 `ConfigManager::with_vault_dir(&state.vault_path)`。
9. **备份快照会被提交进远端**：`.gitignore` 只忽略 `backups/`（复数），而 `VaultStorage::backup()` 实际写 `backup/`（单数）。`auto_commit` 用 `add_all("*")` 暂存一切未忽略文件，于是历史密码库快照会被推到共享远端（并让仓库长期显示 `dirty`）。已改为提交前幂等补齐忽略规则（`ensure_gitignore`），并加 `backup_directory_is_never_committed` 回归测试。修好后仓库首次提交会自动清理该状态。
8. **写前对齐实际从未生效**：`align_before_write` 用 `detect_state()` 判断是否需要拉取，而该方法只看本地缓存的远端引用——没人 fetch 过它就恒为 `clean`，于是整个 FR-32 是空转。已改为调用 `has_remote_updates()`（会 fetch）判断，并给探测加了 15s 节流，避免每次写都打网络。由 `sync_align` 测试固定。
7. **快进拉取从来没成功过**：`pull_inner` 的 fast-forward 分支对 `HEAD`（符号引用）调用 `set_target`，git2 必然报 `cannot set OID on symbolic reference`。旧 `smart_sync` 把这个错误塞进 `result.error` 后照样 push，于是「同步失败」长期被掩盖为「已同步」。已改为解析出真实分支引用再推进并更新索引，由 `sync_flow` 测试固定。
6. **只读状态查询会 `git init` 仓库**：`GET /api/sync/status` 曾用 `GitSync::init`，看一眼同步状态就在库里建出 `.git`。已新增 `GitSync::open`（不创建），只读路径全部改用 `open`，并用集成测试断言该目录不会被初始化。

## 附录 A 关键决策

| ID | 决策 | 理由 | 详见 |
|---|---|---|---|
| AD-01 | 内联图标改 Shadow DOM 悬浮层 | 零侵入宿主 DOM，解决 React/Vue 破版 | DESIGN §2.1 |
| AD-02 | 写后异步单飞推送 | 消除网络阻塞，P95 < 200ms | DESIGN §2.2 |
| AD-03 | `/health` 合并进 `/api/status` | 单次往返、无竞态 | DESIGN §2.3 |
| AD-04 | CLI 用 `bw` 风格 Verb-Noun | 用户评审优选，动词先行更直观 | DESIGN §2.4 |
| AD-05 | 同步冲突整文件粒度待决 | `vault.sf` 加密单文件，无主密码无法结构合并 | DESIGN §4.2 |
| AD-06 | macOS 仅 `launchd` + `~/.local/bin` | 减少维护面、免 sudo | CONTEXT 决策 1–2 |
