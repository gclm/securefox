# Agent Note: 同步冲突按整文件粒度显式待决，不自动裁决

Status: implemented

## Problem

旧 `resolve_conflicts` 在合并冲突时直接 `index.add(their)` 采用远端版本，并自动创建合并提交。注释写着「暂取远端，将来做 JSON 合并」。这意味着本地未推送的改动会被静默丢弃，而且用户完全不会察觉。

## Decision

- `merge_inner` 检测到冲突时不写合并提交、不改 `vault.sf`，只写 `MERGE_HEAD` 把仓库置为待决态，并返回 `SyncError::Conflict` 携带冲突路径。
- `detect_state()` 把 `MERGE_HEAD` 存在或索引含冲突项判定为 `conflicted`，优先级高于其它所有状态。
- 冲突由 `sfox sync resolve --list|--ours|--theirs|--abort` 显式处理：`--ours` 保留本地整文件，`--theirs` 取远端整文件；两者执行前都把当前 `vault.sf` 复制到 `backups/vault-<ts>.sf`，备份失败即中止；`--abort` 回滚到 `ORIG_HEAD`。
- 后台 `SyncWorker` 检测到 `conflicted` 态时拒绝自动提交，避免把待决态埋掉。

## 为什么是整文件

`vault.sf` 是单个加密 blob。没有主密码就无法解密、无法做条目级三方合并；进程内即使有主密码，Git 层也不应承担业务语义合并。因此冲突的最小粒度就是整个文件，`--ours/--theirs` 的语义是「取哪个版本的整库」而不是「合并哪些条目」。

## Alternatives considered

- **保持自动取远端（旧行为）**：最强理由是永不阻塞、用户无感。否掉是因为它违反零数据丢失这条最高优先级，且「无感」等于「丢了也不知道」。
- **在 Git 层做 JSON 结构合并**：能让双方改动都保留，是最理想的方案。否掉是因为 Git 层拿不到主密码，而把主密码传进 Git 合并逻辑会扩大明文暴露面；真正的条目级合并应通过「写前对齐」把冲突概率压到极低，而不是在冲突发生后补救。
- **自动取本地（反向的旧行为）**：至少不丢本地改动。否掉是因为它会静默丢掉远端另一台设备的改动，只是换了一个受害者。

## Consequences

**收益**：冲突永远需要人决策，覆盖前必有备份；`conflicting_merge_is_left_pending_and_preserves_local_file` 等 5 个用例固定该行为。

**代价**：用户必须在 `--ours` 和 `--theirs` 之间二选一，另一方的改动会从当前版本消失（仅存于 `backups/` 与 Git 历史中）。配合写前对齐，实际触发概率很低。

**关联**：写前对齐的取舍见 [2026-12-15-sync-align-before-write.md](./2026-12-15-sync-align-before-write.md)。
