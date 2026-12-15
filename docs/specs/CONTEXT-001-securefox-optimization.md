# CONTEXT-001 SecureFox 全链路优化与浏览器插件/CLI 重塑

| 项 | 值 |
|---|---|
| 状态 | 已冻结 |
| 版本 | v0.6 |
| 日期 | 2026-12-14 |
| 上游依据 | 用户需求访谈与四轮评审定稿（2026-12-14） |
| 变更摘要 | CR-01：CLI 采用 `bw` 风格 Verb-Noun；CR-02：`sync` 8 态状态机与冲突显式化；CR-03：对齐 `bw sync` 语义——`sync` 默认仅 pull、**取消强推**、状态枚举同构、新增写前对齐 |

## 1. A0 需求体检（7 维）

| 维度 | 结论级别 | 事实与边界 |
|---|---|---|
| 范围与边界 | 已确认 | 覆盖 5 大域：浏览器插件交互重做、后端安全与同步可靠性、复用 `bw` 风格的 CLI 重构、单一 `launchd` 运维与异常桌面通知、功能增强（收藏/文件夹/密码历史/可选钥匙串解锁）；不做扩展快捷键、不做 UI 换肤 |
| 使用场景 | 已确认 | 单人本地优先日常使用（macOS + Chrome/Firefox + 终端 `sfox` CLI + Git 同步），高频场景为网页登录填充、弹窗查找/复制/填充、改密与历史回溯、终端取密脚本化、服务后台常驻 |
| 技术约束 | 已确认 | 保持 Rust Workspace（core/api/cli）+ Axum + WXT/React/Zustand；macOS 服务管理定死仅使用 `launchd`（移除 Homebrew 服务分支）；二进制统一免 `sudo` 安装至 `~/.local/bin/securefox` 并建软链 `~/.local/bin/sfox` |
| 现有系统 | 已核实 | 本地 API 监听 `127.0.0.1:8787`，Vault 兼容 Bitwarden JSON；`/usr/local/bin/securefox` 已删除；全仓无外部调用 `/health`；现有 CLI 有 6 个命令为空壳/假实现且 `stdout` 被 `✓ Success` 污染 |
| 质量权衡 | 已确认 | 零数据丢失、不破坏宿主网页、CLI 洁净输出与单一维护面优先于历史命令兼容与炫酷动效；静态链接发布（`vendored-ssl`）为唯一 Release 形态 |
| 协作流程 | 已确认 | 按 `gclm-flow-plan` 冻结 v0.5 基线，产出技术设计（DESIGN）与分阶段执行计划（PLAN），批准后进入实现 |
| 风险控制 | 已确认 | 钥匙串快捷解锁默认关闭、由用户显式开启；不静默覆盖远端 Vault；不明文落盘待保存凭据至 `storage.local`；CLI `get item` 默认遮罩密码；桌面通知去重节流防刷屏 |

## 2. 已确认决策

1. **服务管理单一化**：macOS 定死仅使用 `launchd`（`~/Library/LaunchAgents/club.gclmit.securefox.plist`），移除 CLI 与 `Makefile` 中全部 `brew services` 分支。
2. **安装路径与短命令**：`/usr/local/bin/securefox` 已删除，统一免 `sudo` 安装至 `~/.local/bin/securefox`，并同步建立短命令软链 `~/.local/bin/sfox`。
3. **保留现有 UI 视觉风格**：沿用现有配色、卡片与整体视觉语言，只优化交互流程、布局与入口，不做换肤。
4. **明确非目标**：浏览器插件**不需要快捷键**（移除失效快捷键逻辑）。
5. **弹窗卡片点击行为**：卡片提供显式「填充」主按钮直接填充当前页，点卡片其余区域进详情页，保留用户名、密码与 TOTP 快捷复制。
6. **改密生成器与密码历史**：编辑已有登录项直接内嵌密码生成器（同步支持网页改密/注册内联生成）；每次改密自动保存 `passwordHistory`（Bitwarden 兼容，最近 5 条）。
7. **解锁与状态收口**：默认手动输入主密码，可选钥匙串快捷解锁（默认关闭）；健康检查与状态判定合并为单一 `GET /api/status` 接口，下线冗余 `/health`。
8. **异常可观测性**：服务意外离线与同步连续失败触发桌面通知（带冷却去重）与扩展角标警示。
9. **CLI 复用 Bitwarden `bw` 风格（Verb-Noun）**：顶层直达 `init`/`unlock`/`lock`/`status`/`sync`/`generate`/`import`/`export`/`completion`/`service`，对象操作采用 `list items|folders`、`get item|username|password|totp|uri|folder`、`create|edit|delete item|folder`；摒弃 `bw` 的 base64/encode 管道，改用直观 flags + 交互补全；输出支持人类可读表格 + `--format json` / `--raw`；优先复用本地服务会话，服务离线时回退直读 `vault.sf`。
10. **`sync` 子树按 Git 语义独立建模**：不照搬 `bw sync`（仅 pull）的单词语义，也不沿用现有 `smart_sync`（pull 失败仍 push）；改为 8 态状态机 + fail-fast + 冲突显式化 + 自动备份回滚，配套 `pull/run/status/push/resolve/log/remote/clone/auto/doctor` 十个动作。
11. **同步语义对齐 Bitwarden `bw sync`**：`sfox sync` 默认等价 `sync pull`（`bw` 官方口径：`sync` 只拉取，写操作自动推送）；**取消 `push --force` 强推**（`bw` 无 push 命令，非快进由 Git 保护兜底）；`status` 枚举与 `bw status` 同构（`unconfigured`/`offline`/`locked`/`unlocked` + `lastSync`）；`sync auto` 下启用写前对齐以降低冲突概率。

## 3. 已确认安全假设

| 假设编号 | 假设内容 | 理由 | 影响 | 验证方式 |
|---|---|---|---|---|
| ASM-01 | 仅维护 Chrome / Firefox 扩展（沿用 WXT 构建），不新增 Safari 扩展 | 现有工程已内置两浏览器构建目标 | 无需新增 Xcode 扩展工程 | 已随 v0.5 冻结 |
| ASM-02 | 网页改密/注册表单内联生成强密码与弹窗编辑页生成器一并纳入本次范围 | 形成完整改密体验闭环 | 不改变常规登录页行为 | 已随 v0.5 冻结 |
| ASM-03 | 自动保存/更新提示仅在凭据新增或变更时触发，提供「本次忽略 / 此站点不再提示」 | 防止普通表单误弹或重复打扰 | 需维护站点忽略列表 | 已随 v0.5 冻结 |
| ASM-04 | 密码历史默认保留最近 5 条记录（与 Bitwarden 惯例一致），字段命名为 `passwordHistory` | 兼容 Bitwarden JSON 导入导出且控制 Vault 体积 | 仅新增可选字段，100% 向后兼容旧 `vault.sf` | 回归测试验证 |
| ASM-05 | 下线无调用方的 `/health` 路由，统一以 `GET /api/status` 作为唯一健康与状态入口 | 源码核查全仓无扩展或 CLI 调用 `/health` | 消除重复探测与状态竞态 | 接口集成测试 |
| ASM-06 | CLI 采用 `bw` 风格 Verb-Noun 新指令集后不保留旧的 `add`/`show`/`remove` 兼容层 | 旧命令多为空壳，减少维护面 | 文档与脚本同步更新至新指令集 | 已随 v0.5 冻结 |
