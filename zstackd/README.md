# zstackd

单进程 Rust Mission Control。任务文件是事实来源，SQLite WAL + FTS5 提供可重建的本地索引。Topcoat 页面、运行时和样式内嵌到可执行文件。仅监听 IPv4 回环，默认只读。运行看板无需 Node、CDN 或单独的前端构建。

## 启动与同步

Rust crate 位于 `zstack/zstackd/`。以下命令从 zstack 仓库根目录执行。rustup 会读取仓库根目录的 `rust-toolchain.toml`，使用 Rust 1.100.1。Topcoat 固定在 `2a3ce694`。已缓存工具链和锁定依赖时，可在构建命令前加 `CARGO_NET_OFFLINE=true`。

```sh
cargo build --release --locked --manifest-path zstackd/Cargo.toml
./scripts/zstack serve
```

打开 `http://127.0.0.1:4390`。需要动态端口且不访问 GitHub 时，执行 `./scripts/zstackd serve --port 0 --no-github-poll`，打开终端输出的回环 URL。

公开命令通过 `scripts/zstack` 或 `scripts/zstackd` 运行 `zstackd/target/release/zstackd`，默认把脚本所在仓库作为 `--root`，也接受显式指定的根目录。默认索引为 `<root>/.zstack-cache/zstack.db`。同一根目录的 CLI 和服务应共用默认库，或统一指定同一个 `--db`。数据库绑定规范化后的单一根目录，包含收据和历史记录，按源数据同等保护。

| 启动选项 | 首次导入 / Sync Now | 文件变动 | GitHub |
| --- | --- | --- | --- |
| 默认 | 全量核对 | 原生通知 + 1.5 秒扫描 | 开启，遵循本地配置 |
| `--no-github-poll` | 全量核对 | 同上 | 关闭 |
| `--no-poll` | 全量核对 | 手动同步 | 关闭 |

- `src/jobs.rs` 合并 120 ms 内的通知。原生监听不可用时仍定时扫描。`src/db.rs` 在阻塞线程读取 active、递归 archive 下的 state、events、receipts，以及 BACKLOG、项目 YAML 和 inbox 的路径、修改时间和大小。目录指纹保存在 `task_sources`，未变化的任务跳过内容读取。变更后比对 SHA-256，按任务重建受影响的事件、收据和 FTS，清除消失的记录。文件夹位置决定归档状态，state 优先于 Markdown 同 ID 行。
- 扫描游标和索引一起提交。解析失败保留上次完整快照并在下一次扫描重试。原地修改且字节数与修改时间都不变时，用 **Sync Now** 或 `sync` 强制核对内容。只读模式允许刷新索引和创建缓存锁文件。
- `src/web.rs` 通过 Topcoat `live!`、`RuntimeLayer` 和广播通道更新 tasks、detail、live-badge、telemetry 四个分片。列表和遥测每分钟也会重算时间。Live 表示运行时连接状态。`src/ui.rs` 提供组件和 Rust 内联 SVG，`src/theme.css` 提供深浅主题。没有 `src/app.js` 或自定义 JS 文件。浏览器使用上游 `vendor/topcoat.js`（MIT），事件内少量 `raw!` 负责 DOM 焦点查找和移动。

## 看板与分诊

顶部按上海时间展示今日完成或合入数和近七日趋势。每个归档任务或 active 中的 `completed`、`merged_pending_release` 任务计一次，优先使用 `archived_at`，否则使用 `updated_at`。这是任务完成量近似值，不能当作 GitHub 合并时间统计。Needs Human 含阻塞项。Active workers 按活跃任务的未结束执行、复审、调查、合并线程 ID 去重，依据本地绑定与状态推断。冲突按 PR 去重，工作阶段超过 45 分钟未更新计入 stale。

**Triage** 集中展示需要人工处理、租约过期、PR 冲突、SHA 漂移、CI 失败和要求修改的在途任务。项目和搜索条件仍有效。Live 下输入搜索词可跨分组查询。FTS5 用 unicode61 分词，最多 12 个空白分隔的短语前缀，以 AND 组合。支持中文词首匹配，不保证任意中缀命中。

| 按键 | 操作 |
| --- | --- |
| `j` / `k`、↓ / ↑ | 在当前可见行间移动焦点 |
| Enter / 空格、Esc | 打开焦点行、关闭弹层或退出搜索焦点 |
| 1–6 | Live、Needs Human、In Progress、In Review、Pending Release、Backlog |
| 7–9 | Archived、All、Triage |
| `/`、⌘K、Ctrl K | 聚焦搜索框 |
| `c`、`?` | 写模式新建任务、显示快捷键 |

### GitHub 与操作

`src/pr.rs` 去重在途任务的 GitHub PR URL。`gh pr view` 每项超时 12 秒，`pr_snapshots` 保存状态、合并性、CI 汇总、复审决定、head 和刷新时间。`CONFLICT` 对应开放 PR 的 CONFLICTING 或 DIRTY。CI ✗ 优先于等待中的 CI ●，全部结束且通过或中性时显示 CI ✓，无检查时不显示。Approved、Changes Req、Review Req 显示复审状态。SHA drift 对比对应 PR 的固定 SHA，单 PR 也兼容顶层 `head_sha`。缓存不会改写固定 SHA 或替代 merge-gate。`gh` 缺失、离线或返回错误时保留旧快照，抽屉显示缓存时间。

写模式下，事件轮询与 PR 快照并行。通过 `gh api --hostname github.com user --jq .login` 核实账号。默认读取各项目 `project.yaml` 的 `canonical`，也可显式指定仓库。`.zstack-cache/github-watch.json` 支持 `enabled`、`repos`、`intervalSeconds`（默认轮次结束后 60 秒）、`login`、`watchReviewRequested`、`watchTrackedPrPush`、`watchTrackedPrComments`。前两项也限制 PR 快照轮询。单次 API 调用超时 15 秒，网络故障和 502/503/504 重试一次，间隔由 `ZSTACK_GITHUB_RETRY_DELAY_MS` 控制，默认 1200 毫秒。遇到限流按 GitHub 响应退避。只读模式仅刷新 PR 快照，不推进事件游标或投递。

首次启动写模式且开启 GitHub 轮询时，若 SQLite `meta.github-cursor` 尚未初始化，从 `.zstack-cache/github-cursor.json` 和全量 inbox 的 `event_key` 初始化。随后以 SQLite 为准，保留 Node 格式的游标文件。每个仓库的开放 PR、每个在途 PR 的 head、issue 评论、行内评论和 review 分别使用基线与分页 ETag。无基线的流首次只记录现状。按事件键去重，包括重复请求的轮次；评论 ID 最大值仅供记录。忽略本人评论以及未提交或无正文的 review，不传递评论正文。本人推送在对应阶段有有效工作线程和新鲜租期时记录为 `quiet-sync`，其余符合条件的事件进入投递队列。

抽屉可编辑 priority、phase、next_step。状态核查、请求复审、批准合并、标记可归档由服务端按当前阶段校验。**Approve & Merge 只投递编排指令**，要求请求的 PR 和完整 SHA 与当前任务一致，已知冲突或漂移会拒绝。接收方仍须复核远端、CI、复审和门禁。服务不会自行调用合并、归档或发布命令。只读、归档及纯 Markdown 记录的操作按钮禁用。

## 在隔离副本写入

只复制任务和项目，避免复制 webhook 配置或缓存。避免同时运行多个任务写服务。Rust CLI 可与同根目录的 Rust 写服务并用。

```sh
copy="$(mktemp -d /tmp/zstackd-write.XXXXXX)"
bin=./scripts/zstackd
cp -R tasks projects "$copy/"
mkdir -p "$copy/projects/example"
cp projects/_template/project.yaml "$copy/projects/example/project.yaml"
"$bin" --root "$copy" init-task demo-local example "Verify dashboard" --phase backlog --priority P1
"$bin" --root "$copy" set-phase demo-local implementing --next "Check the timeline"
"$bin" --root "$copy" append-event demo-local heartbeat '{"note":"fixture"}'
"$bin" --root "$copy" board
env -u ZSTACK_WEBHOOK_URL -u ZSTACK_WEBHOOK_SECRET \
  "$bin" serve --root "$copy" --port 0 --write --no-poll
```

每个根目录只允许一个 `serve --write` 进程，启动时独占 `.zstack-cache/zstackd-serve.lock`。CLI、网页、扫描和后台作业分别在写入时等待 `.zstack-cache/zstackd-write.lock`，网络请求期间释放写锁。SQLite 忙等待为 5 秒。任务写入使用 IMMEDIATE 事务和 `.zstack-cache/zstackd-undo.json`。逐文件临时写入、sync、rename，导入后提交 SQL 标记。失败恢复旧内容。中断后用**原根目录与原数据库**重启写者恢复。外部读者仍可能看到多个 rename 之间的中间状态，未覆盖掉电和不配合的第三方写者。

## Inbox 与守护进程

抽屉动作与 GitHub 事件先追加至 `.zstack-cache/inbox.jsonl` 并同步到磁盘。每次投递结果都以同一 ID 追加，读取时按 ID 浅合并，保留显式 null 与外部状态。Rust 新增行的 `signature` 是移除该字段后按原字段顺序紧凑序列化的 HMAC-SHA256。密钥优先取 webhook secret，未配置时生成私有 `.zstack-cache/inbox.key`。首次写服务启动时，SQLite 记录交接时已有的未签名 queued ID，普通历史队列留待核对。此后新增的未签名 queued 动作需带时间戳与 copy_command，支持停机后恢复。内置桥接动作沿用各自的恢复规则。

服务从 `.zstack-cache/webhook.json` 读取 `webhook_url` 与 `secret`，缺项回退到 `ZSTACK_WEBHOOK_URL`、`ZSTACK_WEBHOOK_SECRET`。未配置时只记录本地动作。两者齐备后 POST JSON，按实际请求字节计算 `x-zstack-signature: sha256=<hex>`，仅使用环境变量配置时另带 Rust 兼容头 `x-zstack-signature-256`。不跟随重定向。所有 2xx 视为成功。超时默认 15000 毫秒，可设 `ZSTACK_WEBHOOK_TIMEOUT_MS`。网络故障、408、429 与 5xx 默认在 2、5、15、30、60 秒后重试，`ZSTACK_WEBHOOK_RETRY_DELAYS_MS` 支持逗号分隔的毫秒数。重启恢复 24 小时内未处理的 `webhook-retrying` 和 Rust 中断的排队动作。已完成、已派发、投递成功或重试耗尽的动作不会自动重发。接收端应以 `action_id` 去重，尤其是已接收请求却丢失响应时。

`--no-poll` 和 `--no-github-poll` 不关闭写模式的 webhook 队列。隔离预览请用只读模式。下例沿用上面的无凭据临时副本，启动前先停止前台写服务。

```sh
"$bin" --root "$copy" daemon start --port 0 --read-only --no-poll
"$bin" --root "$copy" daemon status
"$bin" --root "$copy" daemon restart
"$bin" --root "$copy" daemon logs
"$bin" --root "$copy" daemon stop
```

守护进程继承命令环境，端口依次取 `--port`、`ZSTACK_BOARD_PORT`、4390。0 表示动态端口。默认只读，需显式 `--write` 启用投递。启动检查 `/health` 和 PID，停止前验证进程锁与身份，发送 SIGTERM。重启沿用端口、数据库与运行选项。状态、锁与日志使用 `.zstack-cache/zstackd-daemon.{json,lock,log}`，不注册 launchd。直接运行的 `serve` 由启动它的进程管理。SIGTERM 会等待进行中的投递记录结果，再释放服务锁。

macOS 上可用 `daemon install --dry-run` 预览登录服务配置。`daemon install` 注册可写的回环服务，`daemon uninstall` 移除它。使用前先完成旧服务交接。

## CLI 与迁移

[迁移指南](MIGRATION.md) 列出核心命令、运维边界、只读诊断、并行预览、切换和回退步骤。用 `./scripts/zstackd doctor --json` 可直接检查仓库，无需数据库。`push-private`、`sync-template` 和 `check-secrets` 也直接读取文件。其余任务命令可使用全局 `--root` 和 `--db`。

`init-task <id> <project> <title> [--phase ...]` 和 `set-phase <id> <phase>` 支持 `--priority P0|P1|P2`、`--kind`、`--severity`、`--owner`、`--bucket`、`--source`、`--depends-on`、`--has-migration [true|false]`、`--release-id`、`--lease-minutes`（正整数）、可重复的 `--pr`、`--next` 或 `--next-step`。Rust 更严格地校验优先级和重复 ID。网页创建与编辑直接更新 state、事件和索引，如需刷新 Markdown，用副本的 `board` 命令。

## HTTP 与验证

- GET `/health`、`/api/health`、`/api/github/status`。启用轮询的写服务支持同源 JSON POST `/api/github/sync` 与 PATCH `/api/github/config`，仅允许更新 enabled、intervalSeconds。
- GET `/`、`/task?id=...`、`/theme.css`、`/topcoat.js`、`/api/search?q=...&project=...`、`/api/detail?id=...`、`/api/events`（SSE ready / refresh）。
- POST `/shards/{tasks,detail,telemetry,live-badge}` 与 `/rpc/sync_now`。写 RPC 为 `/rpc/{create_task,update_task,request_check,edit_task,task_action}`。保留旧 RPC 参数。
- 写模式下，POST `/api/{tasks,phase}` 要求 JSON 和 `X-Zstackd: 1`。同源 JSON POST `/api/actions` 支持看板动作及 `event_key` 去重，`/api/actions/{id}/retry` 可重试未处理的投递。批准合并及其手动重试都校验固定 PR 和 SHA。回环、Host 和 Topcoat OriginPolicy 适用于可信本机单用户场景，不提供身份认证。

```sh
export CARGO_NET_OFFLINE=true
cd zstackd
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

回归测试将 CLI 输出、任务、收据和 Markdown 与迁移前记录的基准逐项对照。发布测试只使用临时 Git 仓库。端到端测试启动真实子进程和回环接收器，验证 SSR、只读限制、Topcoat WebSocket 更新、HMAC 与 inbox。浏览器验收独立执行。测试不会合并 PR、发送真实 T3 指令或切换服务。

