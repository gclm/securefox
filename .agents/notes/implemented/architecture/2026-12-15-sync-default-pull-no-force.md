# Agent Note: 同步默认只拉取，且永不强推

Status: implemented

## Problem

旧 `smart_sync` 在 pull 失败后仍然继续 push，并且把错误塞进 `result.error` 后照常返回成功。结果是网络或鉴权故障时本地提交照发，远端一旦拒收就形成分叉，而用户看到的是「已同步」。同时仓库里存在 `push --force` 这条路径，一次误操作就能覆盖远端历史。

## Decision

- `sfox sync` 无子命令等价 `sync pull`。写操作（条目/文件夹增删改）由后台 `SyncWorker` 自动提交并推送，因此 `sync` 的常规职责只有「拉取对齐」，与 Bitwarden `bw sync` 的语义一致。
- `sync run` 按 pull → 冲突检查 → push 顺序执行，任一步失败立即返回非零退出码；pull 失败绝不进入 push 阶段。
- `sync push` 只作为「后台推送失败后的补偿」存在，不提供 `--force`，不使用 `+refspec`。非快进推送由 Git 远端直接拒绝。
- `smart_sync()` 在 Rust 侧同样 fail-fast：`pull_with_retry` 返回 `Err` 即 `?` 传播，不再把错误降级成结果字段。

## 为什么不照搬 `bw`

`bw` 的服务端是唯一权威，客户端从不合并，所以它连 push 命令都没有。SecureFox 的 Git 远端只具备 ref 权威（拒收非快进），不具备内容裁判权，合并必须发生在客户端，因此保留 `push` 作为补偿入口，但用 Git 的非快进保护替代「自觉不强推」。

## Alternatives considered

- **完全移除 `sync push`（像 `bw` 一样）**：最强理由是与标杆完全一致、零覆盖风险。否掉是因为后台推送失败后（断网、鉴权过期）用户没有任何办法把本地提交补推上去，只能等下一次写操作触发；保留一个不带 `--force` 的 `push` 既给了出口，又不会破坏远端。
- **保留 `--force` 但加二次确认**：能满足「远端确实写坏了需要重置」的场景。否掉是因为确认框挡不住脚本调用，且一旦远端历史被覆盖，`vault.sf` 的旧版本只能从本地 `backups/` 找回，代价与收益不对等。
- **`sync` 默认双向（pull+push）**：与用户直觉里「同步 = 两边一样」更贴近。否掉是因为写操作已经自动推送，默认双向会让每次手动 `sync` 都多一次 push 往返，且在 pull 失败时放大分叉风险。

## Consequences

**收益**：pull 失败时本地不再产生新提交、远端不再被推送；强推覆盖远端的路径为零，`scripts/verify.sh` 对 `--force` 与 `+refs/` 做产物断言。

**代价**：远端历史真的写坏时，只能通过手工 `git push --force` 在仓库外处理，CLI 不提供。这是有意为之的摩擦。

**遗留**：`sync run` 与 `sync push` 的命名在 CLI 指令集审计中被指出语义偏虚（「run」不说明做什么），是否改名见后续笔记。
