# Agent Note: audit 逻辑下沉 core，CLI 与扩展共用一份判定

Status: implemented

## Problem

`sfox audit` 第一版把五类检查写在 `cli/src/commands/audit.rs`，扩展完全看不到；要让扩展显示就得再抄一份判定规则，之后 CLI 说弱、扩展说不弱只是时间问题。

## Decision

- 检查逻辑搬到 `core::audit`，接口是纯函数 `run_audit(&Vault, &AuditOptions, &dyn BreachLookup) -> AuditReport`。
- 泄露查询走 `BreachLookup` trait：生产用 `HibpLookup`（阻塞 reqwest），测试用内存 map，**网络永不进单测**。
- `GET /api/audit` 在服务端计算，用 `spawn_blocking` 包住阻塞 HTTP，不拖慢异步运行时。
- CLI 有 token 时调 API，否则本地 `run_audit`——两条路径共用同一份规则，不存在漂移。
- 报告结构 camelCase，`ReuseGroup.members` 带 `itemId`，扩展点一条就能跳编辑页。

## 为什么不是扩展直接读 CLI 写的报告文件

扩展没有读任意文件的权限，要靠服务端代读，绕一圈又回到「服务端持有报告」；而且文件方案是「上次 CLI 什么时候跑的」，不是实时的。

## Alternatives considered

- **扩展只显示 CLI 结果文件**：数据陈旧、权限绕路。否掉。
- **扩展自己算五类检查**：要在浏览器里再实现一遍 HIBP 客户端和弱密码规则，且 CORS 与 k-anonymity 请求都得从扩展发。否掉。
- **保留两份规则、写测试保证一致**：测试能抓部分漂移，抓不住语义漂移（比如一方改了阈值）。否掉。

## Consequences

**收益**：一份判定、三处可用（CLI / 扩展 / 未来 API 消费者）；扩展点条目直达编辑页；core 单测 7 项不碰网络。

**代价**：`core` 新增 `reqwest` + `sha1` 依赖（`sha1` 原本就在依赖树里）；`SECUREFOX_API_ADDR` 环境变量成为 CLI 寻址服务的正式入口（测试用，多实例也需要）。

**验证**：core 7 项（判定、分组、阈值边界、去重、离线短路）；api 4 项（401 / 200 / `only` 过滤 / 未知 check）；cli 新增「删掉磁盘 vault 后仍出报告」用例证明走的是 API；扩展 tsc + 产物断言「密码健康页进 bundle」。

**关联**：泄露查询默认开启的取舍见 [2026-12-15-audit-k-anonymity-default-on.md](../feature/2026-12-15-audit-k-anonymity-default-on.md)。
