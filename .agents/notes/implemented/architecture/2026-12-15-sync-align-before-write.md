# Agent Note: 写前对齐用真实 fetch 判断，并做 15 秒节流

Status: implemented

## Problem

两台设备同时编辑同一密码库时，后提交的一方会在 push 阶段被拒收，进入冲突待决流程，用户得手工二选一。`bw` 不存在这个问题，因为它的写入必经服务端校验。另外第一版 `align_before_write` 用 `detect_state()` 判断是否需要拉取，而该方法只读本地缓存的远端引用，没人 fetch 过就恒为 `clean`，整个功能从未生效。

## Decision

- 开启 `sync auto` 时，条目与文件夹的写操作在落盘前先调用 `align_before_write`。
- 是否需要对齐由 `has_remote_updates()`（会真实 fetch）决定，不由 `detect_state()` 决定。
- 对齐探测按 15 秒节流（`align_min_interval`），同一窗口内的多次写操作只 fetch 一次。
- 拉取成功后用当前会话 `reload_vault` 刷新内存，再应用本次写入；拉取失败不阻断写入，只记 `last_sync_error`，让冲突走待决流程。

## 为什么节流是 15 秒

不节流会让每一次本地写操作都变成一次网络往返，把「本地优先」退化成「在线优先」。15 秒的依据是：人在两台设备上做出互相冲突的编辑，间隔几乎不可能小于这个数；再大则会放过真实的分叉窗口。这是一个经验值，不是推导值。

## Alternatives considered

- **每次写入都 fetch（不节流）**：正确性最强，窗口为零。否掉是因为写路径变成网络路径，离线时每次写都要等 fetch 超时，与本地优先的核心目标冲突。
- **只在后台周期任务里拉取，写前不对齐**：实现最简单，零额外网络开销。否掉是因为周期任务默认 600 秒一次，两台设备在这个窗口内的编辑几乎必然冲突，用户会频繁看到待决提示。
- **用 `detect_state()` 判断（第一版实现）**：零网络开销。否掉是因为它只看缓存引用，从未 fetch 时恒返回 `clean`，功能等于不存在；这个错误由 `sync_align` 集成测试暴露。

## Consequences

**收益**：`sync auto` 开启时，远端领先的提交会在写入前被拉进来，本地写入基于对齐后的树；`write_pulls_remote_changes_before_applying` 固定该行为。

**代价**：写路径多了一次受节流约束的 fetch；`sync auto` 关闭时不做对齐，冲突概率回到周期拉取的窗口大小。

**关联**：冲突发生后的处理见 [2026-12-15-sync-conflict-explicit.md](./2026-12-15-sync-conflict-explicit.md)。
