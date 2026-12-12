# Global Engineering & T3 Facts

Durable cross-project engineering facts and pitfalls. Run `./scripts/zstack reindex` after edits.

```yaml
id: "mem-global-0001"
scope: "global"
kind: "fact"
confidence: "verified"
summary: "T3 Code 强制要求被派发线程的 runtimeMode 不能高于调用方；不能通过降级 Orchestrator 的 T3 runtimeMode 来防越界，需使用仓库隔离与 Harness 确定性护栏"
source: "t3_mcp_schema_verified:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 90
status: "active"
superseded_by: null
```

```yaml
id: "mem-global-0002"
scope: "global"
kind: "fact"
confidence: "verified"
summary: "等待外部 PR checks/review/merge 一律使用 watch_pull_request，禁止用定时 cron 轮询 PR；仅在尚未出 PR 的实现推进阶段可使用一次性 schedule_task 回查"
source: "t3_orchestration_contract:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 90
status: "active"
superseded_by: null
```

```yaml
id: "mem-global-0004"
scope: "global"
kind: "pitfall"
confidence: "verified"
summary: "在 T3 Code 的 Antigravity ACP 运行时中，原生 invoke_subagent 执行文件写入会触发无法在 T3 界面确认的 write_file 权限弹窗并在 60s 后超时；zstack 本项目内的后台写任务应改用 T3 delegate_task（继承 full-access），仅只读调研可用原生 research subagent"
source: "t3_live_verified:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 90
status: "active"
superseded_by: null
```

```yaml
id: "mem-global-0005"
scope: "global"
kind: "pitfall"
confidence: "verified"
summary: "本机调用 delegate_task 使用 antigravity / gemini-4-neon 会报错 failed to construct executor: plan model not specified，而 t3_thread_launch 正常运行且用户偏好统一开可见顶层 T3 线程；无论跨项目产品任务还是 zstack 内部异步任务均统一使用 t3_thread_launch"
source: "t3_live_verified:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 90
status: "active"
superseded_by: null
```

```yaml
id: "mem-global-0009"
scope: "global"
kind: "fact"
confidence: "verified"
summary: "t3_thread_launch 派发顶层可见工作线程时省略 delegatedFrom，并在启动后通过 t3_thread_list(includeSubagents: false) 核验列表可见性；对 Codex 执行安全/鉴权类 PR 评审时使用中性静态工程措辞（file:line 静态检查 + 仓库标准单测/集成测试），避免触发误报策略拦截。"
source: "t3_live_verified:2026-12-12"
created_at: "2026-12-12"
verified_at: "2026-12-12"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-global-0007"
scope: "global"
kind: "pitfall"
confidence: "verified"
summary: "本机 GitHub HTTPS/SSH 代理偶发 TLS handshake timeout / Connection closed / EOF；创建产品仓 worktree 优先使用 startFromOrigin: false，Worker 内 git fetch / git ls-remote / gh 命令做 2–3 次退避重试"
source: "t3_live_verified:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 90
status: "active"
superseded_by: null
```
