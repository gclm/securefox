# SecureFox 文档索引

本文件是文档的唯一入口。代码改动的历史由 git 承载，需求与设计的当前状态由 `docs/specs/` 承载。

## 1. 规格与设计（本次优化产出的基线）

| 文档 | 回答什么 | 状态 |
|---|---|---|
| [CONTEXT-001](./specs/CONTEXT-001-securefox-optimization.md) | 需求体检、已确认决策、安全假设 | v0.6 冻结 |
| [PRD-001](./specs/PRD-001-securefox-optimization.md) | 为什么做、做什么、P0/P1 与成功指标 | v0.6 冻结 |
| [SPEC-SECUREFOX-001](./specs/SPEC-SECUREFOX-001-optimization.md) | 32 条 FR、32 条 AC、追溯矩阵 | v0.6 冻结 |
| [DESIGN-SECUREFOX-001](./specs/DESIGN-SECUREFOX-001-optimization.md) | 方案取舍、架构、接口、数据、迁移回滚 | v0.2 |
| [PLAN-001](./specs/PLAN-001-securefox-optimization.md) | 20 个任务、里程碑、**32 条 AC 证据表**、实施期缺陷清单 | v0.2 执行中 |

## 2. 使用与开发

| 文档 | 内容 |
|---|---|
| [USER_GUIDE_CN.md](./USER_GUIDE_CN.md) | 面向使用者的功能说明 |
| [AUTO_SYNC_CN.md](./AUTO_SYNC_CN.md) | Git 自动同步原理与配置 |
| [DEVELOPMENT.md](./DEVELOPMENT.md) | 英文开发指南 |
| [DEVELOPMENT_CN.md](./DEVELOPMENT_CN.md) | 中文开发指南 |
| [TECHNICAL_DESIGN.md](./TECHNICAL_DESIGN.md) | 早期技术设计（部分内容已被 DESIGN-SECUREFOX-001 取代） |

## 3. 项目命令

```bash
make install      # 安装到 ~/.local/bin（免 sudo），并建 sfox 软链
make update       # 重建、重装、重启 launchd
make test         # cargo test --workspace
./scripts/verify.sh   # 全量门禁：测试 + tsc + wxt build + 产物断言
```

```bash
sfox login                  # 解锁服务并记住会话（之后命令免密）
sfox logout                 # 锁定并忘记会话
sfox status                 # 服务/锁/sync 一览
sfox audit                  # 密码健康报告（--offline 跳过联网泄露查询）
sfox item list              # 列表（--format json 供脚本）
sfox item get <q> --field password --raw
sfox sync status|run|pull|push|resolve|doctor
sfox service install        # 只注册 launchd agent，不启动
sfox service start|stop|restart|status|logs
```

## 4. 手工验收夹具

`extension/manual-checks.html` 按 AC 编号分成 5 节，用于人工确认内联图标、受控输入框、两步登录与改密生成。
它需要以 http 提供（`file://` 下内容脚本不会注入）：

```bash
cd extension && python3 -m http.server 8123 --bind 127.0.0.1
# 打开 http://127.0.0.1:8123/manual-checks.html
```

## 5. 当前交付状态

- **20/20 任务完成**，32 条 AC 全部有证据（17 条可复跑自动化、3 条浏览器实测、其余人工确认），清单见 PLAN §7.1。
- 交付时状态：`sfox status` 显示 `sync: clean (ahead 0, behind 0, dirty 0)`，服务由 launchd 托管，`./scripts/verify.sh` 全绿。
- 实施期间发现并修复 9 个既有缺陷（含「快进拉取从未成功」「写前对齐空转」「备份快照会被提交」三个沉默失效），清单见 PLAN §10。
