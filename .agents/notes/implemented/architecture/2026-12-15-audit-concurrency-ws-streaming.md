# Agent Note: 健康页用并发 + WebSocket 流式推送，而不是 SSE

Status: implemented

## Problem

`sfox audit` 下沉服务端后，扩展端首开健康页报 `timeout of 10000ms`。根因是两层叠加：HIBP 单次往返 2.5~3s（本机实测），而泄露查询**串行**逐个发，N 个不同密码要 N×3s；扩展 axios 超时 10s，4 个密码就超。CLI 不超时所以之前没暴露。

## Decision

- **并发是根因修复**：`run_audit` 内部改为收集哈希 → 去重 → 8 路有界并发（`std::thread::scope`，core 零新依赖）。签名不变，CLI 与既有测试自动受益。
- **流式是体验修复**：`POST /api/audit` 立即返回四类离线结果 + `taskId` + 一次性 `wsTicket`；泄露半场在后台跑，事件经 WebSocket 推送。
- **WS 鉴权用一次性 ticket**，不用 session token：浏览器 `WebSocket` API 发不出 `Authorization` header，token 走 URL 会进日志。ticket 绑定 taskId、60s 过期、首用即废；TraceLayer 改为只记 method + path。
- **客户端断开即取消**：WS 关闭置 `AtomicBool`，`CancelableLookup` 在每次 HIBP 请求前检查，不浪费配额。
- 现有 `/ws` 是空壳（只收不回、无鉴权、扩展 0 处使用），这次替换为真 handler。

## 为什么不用 SSE

有现成 WS 路由与依赖，不另开流式通道。SSE 与 WS 都没有「响应超时」概念，但 SSE 同样发不出 `Authorization` header、同样要走 ticket，收益不比 WS 多；而 WS 是双向的，后续（如「重新扫描」按钮直接发消息）不用再加端点。

## Alternatives considered

- **只并发不流式**：N 从 12s 降到 1.5s，但大库（100 个密码）仍要 ~40s，扩展还得等。否掉。
- **分两个端点（先离线 GET 再泄露 GET）**：能做两阶段，但泄露请求仍可能超 10s，且没有进度。否掉。
- **SSE**：见上。否掉。
- **token 走 query**：省 30 行，代价是 token 进日志。否掉。

## Consequences

**收益**：4 个密码从 12s → 1.5s；首屏（四类）<50ms；泄露查询有进度、逐条出现；泄露失败/断线只影响泄露区。

**代价**：`/ws` 从空壳变成有状态协议（started/progress/finding/done/error），多了一个 broadcast 通道和 ticket 生命周期要维护；ticket 是一次性的，断线重连等于重新扫描（不能续传）。`futures-util` 加为 api 直接依赖（已在依赖树里），`tokio-tungstenite` 加为 dev-dep，零新 crate。

**验证**：core 11 项（含 `breach_lookups_run_concurrently`：16×150ms 查询 0.31s 跑完）；api 15 项（无/伪 ticket 401、POST 返回离线报告、WS 收 started→终态、同 ticket 二次连接被拒）；端到端真实 HIBP：started 0.0s → 4/4@1.5s → done。测试抓到一个真竞态：后台任务早于订阅者发 `started`，broadcast 只投递给已存在的订阅者，改为 WS handler 订阅后自己发。

**关联**：audit 下沉 core 的决策见 [2026-12-15-audit-in-core-single-source.md](./2026-12-15-audit-in-core-single-source.md)。
