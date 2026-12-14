# zstackd 服务迁移与回退

公开 CLI 和默认 4390 看板均由 `zstackd` 提供。Rust crate 位于 `zstack/zstackd/`。在 zstack 仓库根目录执行 `cargo build --release --locked --manifest-path zstackd/Cargo.toml`。工具链和依赖已缓存时可加 `CARGO_NET_OFFLINE=true`。包装脚本默认指向所在仓库，显式指定的 `--root` 优先。

## 一条命令并行预览

```sh
./scripts/zstackd serve --port 4391
```

打开 `http://127.0.0.1:4391`。原看板保持运行。新看板监听磁盘变化，写操作返回 403。按 Ctrl-C 停止。默认索引位于 `<root>/.zstack-cache/zstack.db`，包含任务与收据，按私有数据管理。需要指定索引路径、动态端口并关闭 GitHub 查询时，执行 `./scripts/zstackd serve --db "$(mktemp -d)/preview.db" --port 0 --no-github-poll`。

## 切换前检查

```sh
./scripts/zstackd doctor
./scripts/zstackd doctor --json
```

诊断直接读取磁盘，不打开 SQLite、不修复数据、不请求 GitHub。active 和 backlog 分别统计有效的非 backlog 和 backlog 状态，archived 按归档下的状态文件计数。schema.checked 含无效任务，schema.invalid 单列。检查内嵌的任务和收据契约，升级源 schema 后需同步并重跑对照测试。

- **退出 1** 表示状态无效、密钥命中、已绑定复审失效、SHA 漂移或 ready_to_merge 缺少通过或已豁免的独立复审。先核查 errors 和 secrets.hits。递归扫描跳过 .git、node_modules、.zstack-cache、`target/` 目录、软链接，命中只显示位置和规则。
- **退出 0** 仍需检查 warnings。开发中和复审中分组的非 release 任务按 lease_minutes 与状态更新时间、末条事件、最新收据修改时间中最晚一项判断。缺少租期、过期、in_review 等待首份复审均提示。SHA 只比较本地状态、门禁与收据，实际合并前仍需复核远端。

## 命令范围

| 命令 | Rust 支持范围 |
| --- | --- |
| status、active | 支持文本、status --all / --json 和 active --live，每次同步 |
| board、init-task、set-phase | 支持状态、事件、BOARD 和 BACKLOG 重建。保留更严格的 ID、优先级与正整数租期校验 |
| bind-thread、next-request-id、append-event | 支持位置或命名的绑定参数、幂等复用、JSON 对象事件。命令决定事件类型和时间 |
| check-receipt、ingest-receipt | 支持角色、SHA、stdin、--from-file、T3 output 封装、独立复审与重复入库。check-receipt 可能更新 PR 固定 SHA，按写命令处理 |
| waive-finding、merge-gate | 支持按 SHA 豁免与项目审批。仅采信该任务目录中的收据 |
| archive-task、reindex、check-secrets | 支持按 UTC 月份移动整目录、重建 memory/INDEX.md、全量或指定路径扫描 |
| serve | 支持 --host 127.0.0.1 / localhost、--port，默认只读。使用 Topcoat 界面和 README 列出的 API，未承诺旧 HTTP 客户端兼容 |
| daemon | 支持 start、stop、status、restart、logs 和 macOS install / uninstall。install --dry-run 只输出配置 |
| push-private、sync-template | Rust 实现私有仓库快进同步和白名单模板导出、发布，均支持 --dry-run |
| Rust 扩展 | doctor、sync、search |


## 切换和回退

1. 先用 `cargo test --manifest-path zstackd/Cargo.toml --test parity --test e2e` 验证。测试使用临时目录和固定的 CLI 基准。比较真实副本的状态、门禁与看板，检查搜索、实时刷新和抽屉。
2. **只切换读入口** 时保留现有服务为唯一写者，将书签或调用方切到预览 URL。回退时关闭预览并恢复旧入口。预览时不传 `--write`，显式选择空闲端口。
3. **切换写入** 需另行授权并安排停写窗口。隔离演练只复制任务与项目到临时根目录，用 `--port 0` 和模拟接收端。正式交接前暂停旧任务写者和自动投递，确认旧服务不会自动重启。备份并核对任务、收据、`.zstack-cache/github-cursor.json`、`github-watch.json` 和 `inbox.jsonl`。逐条核实旧 queued 和 webhook-failed，避免重放已处理动作。保留同一根目录和交接时的游标，不复用演练数据库。首次写服务从 Node 文件导入游标和历史队列基线，后续重启使用 SQLite 中的记录。
4. 确认 webhook 目标、原始字节签名、gh 账号与仓库范围。运行 doctor、sync 和抽样 merge-gate。Rust CLI 和写服务共用根目录与数据库，按次串行写入。老客户端若依赖其他 Node HTTP 路由或任务完成提醒，先确认调用方的迁移安排。
5. 正式切换时，先移除旧版 LaunchAgent，再使用 `./scripts/zstack daemon install`。生成的 launchd 配置直接运行 `zstackd/target/release/zstackd --root <root> serve --host 127.0.0.1 --port 4390 --write`，可执行文件与根目录均使用绝对路径。无需另起 `daemon start`。核对 `/health`、`/api/github/status`、最近事件、inbox 投递结果及主线程实际收到的动作 ID。HTTP 2xx 只能证明接收端应答。两个关闭 GitHub 轮询的开关均不关闭写模式的自动投递。
6. **写入后回退** 向新服务发送 SIGTERM，等其排空在途投递并退出，保留根目录和数据库。如有中断日志先用同一根和数据库恢复。核对切换后的任务、事件、收据和已投递动作，完成增量对账后再启用单一旧写者。禁止直接用旧快照覆盖新数据或重放已交付指令。
