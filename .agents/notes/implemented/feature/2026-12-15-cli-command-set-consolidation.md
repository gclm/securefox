# Agent Note: CLI 指令集收敛：删冗余、正命名、补会话

Status: implemented

## Problem

第一版 CLI 重写后仍有三类不合理：① `version` 与 `--version` 重复；`vault lock` 需要 token 但 CLI 没有产生 token 的途径，永远只能提示用户去插件里锁；`service start` 与 `install` 行为完全一样（都写 plist 并 bootstrap）。② `sync run`、`vault unlock`、`folder rename <old> <new>` 的名字不说明做什么或容易写反。③ 每个读命令都要重新输主密码，终端体验很差，这是「CLI 不好用」的核心。

## Decision

- **删 3 条**：`version`（`--version` 已覆盖）、`vault unlock`/`lock`（被 `login`/`logout` 取代）、`service start` 与 `install` 合并职责：`install` 只写 plist 不启动，`start` 单独保留。
- **改名 3 条**：`sync run` → `sync full`；`vault unlock` → `vault verify`（它只验证密码能解，不建会话）；`folder rename <old> <new>` → `folder rename <name> --to <new>`。
- **补 2 条**：顶层 `login` / `logout`。`login` 解锁本地服务并把 token 写入 `~/.securefox/session`（`0600`）；之后所有命令自动复用 token 走本地 API，不再提示密码。`logout` 锁服务并删 token。
- `sync auto` 保持「不带参数显示配置、`on`/`off` 设置」的惯例。

## 为什么是 login/logout 而不是修 unlock/lock

`unlock`/`lock` 暗示操作对象是「密码库」，但 CLI 真正操作的是「CLI 与本地服务之间的会话」。改名之后语义才对得上：`login` 建立会话、`logout` 结束会话、`vault verify` 只验证密码不建会话。三者各司其职。

## Alternatives considered

- **保留 `vault unlock` 并让它写 token**：改动最小。否掉是因为名字仍在撒谎——用户看到 unlock 会以为「密码库被解锁了」，实际上服务可能根本没在跑。
- **给 CLI 加 `--session` 参数，由用户手动传 token**：与 `bw` 的 `BW_SESSION` 一致。否掉是因为每次都要 `export` 一长串 token，对「自己在终端用」这个主要场景太繁琐；token 落文件 + 自动复用更顺手，`--session` 仍保留给脚本。
- **`service install` 直接启动**：少敲一条命令。否掉是因为「安装」和「启动」是两件事，用户装完可能想先检查配置；静默拉起守护进程不符合最小惊讶。

## Consequences

**收益**：终端里输一次密码后所有命令免密；一个永远失败的 `vault lock` 消失；`install` 不再静默启动守护进程。`cli/tests/cli.rs` 17 项通过，`removed_commands_are_rejected_with_usage_error` 固化删除项，`vault_verify_reports_counts_without_a_session` 固化 verify 语义；`login`/`logout` 做过一次性演示库的端到端验证（token 0600、免密读、logout 清除）。

**代价**：token 以明文落盘（`0600`），任何以本机用户身份运行的进程都可读。这是与「免密」的必然交换；`logout` 与会话超时是退出路径。

**关联**：同步子命令的取舍见 [2026-12-15-sync-default-pull-no-force.md](../architecture/2026-12-15-sync-default-pull-no-force.md)。
