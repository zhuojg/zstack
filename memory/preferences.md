# User Preferences

Durable workflow and engineering preferences (sanitized generic subset exported from active operational experience). Changes here require explicit user confirmation (see `policies/memory-governance.md`).

```yaml
id: "mem-pref-0001"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "默认权限尽可能开放、流程高度自动化；日常研发在通过独立固定 SHA 复审与门禁后自动合入 main，仅在生产写操作/发布、破坏性远端操作或连续 3 轮复审不收敛时停机询问"
source: "user_instruction:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0003"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "结项和阶段汇报保持简洁中文，给出可点击 PR/线程链接、精确合入 SHA 与明确未覆盖风险（例如未做真实 DB/浏览器验收或未部署生产）"
source: "user_instruction:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0004"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "zstack 默认优先使用 Antigravity / Gemini 4 Neon 作为 Orchestrator，同时保留 Claude Code 与 Codex 护栏以便在 T3 中随时无缝切换"
source: "user_instruction:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0006"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "Orchestrator 主线程只保留快速决策与秒级动作；所有异步任务（无论跨项目产品任务还是 zstack 内部脚本、批量更新与提交）统一通过 t3_thread_launch 开可见的顶层 T3 线程执行，方便用户直接查看和管理"
source: "user_instruction:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0007"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "BACKLOG.md 严格区分为 My Queue（本人亲自实施）与 Product / Team Ideas（产品想法或拟分派团队）；Orchestrator 推荐下一步开发任务时只从 BOARD.md 与 My Queue 选取，不把团队池条目当成本人待办推荐"
source: "user_instruction:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0008"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "所有通过 t3_thread_launch 派出的顶层工作线程均附带主动回调契约（完成或阻塞时 t3_thread_send mode:queue 唤醒主 Orchestrator 线程），长任务辅以一次性 schedule_task 防掉线兜底；回调仅作唤醒信号，主线程仍自行读回核验"
source: "user_instruction:2026-11-23"
created_at: "2026-11-23"
verified_at: "2026-11-23"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0012"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "沟通与汇报纪律：常规推进中的重试与小错保持静默，仅在用户正关注事项失败/卡顿/明显延误或需拍板时当场汇报；升级拍板必须整理成「选项 + 推荐」；沟通与文档中禁用「ADLC」缩写；提及 PR 必须附 1 行作用摘要，不只报编号；对外通知与外部作者 PR 评论须先草拟并经用户确认后再发送"
source: "user_instruction:2026-11-24"
created_at: "2026-11-24"
verified_at: "2026-11-24"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0014"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "生产发布须由用户明确启动当批次与目标环境。启动后连续推进 type-check:tsc、变更组件 diff、逐个推 version tag、并行镜像构建、helm diff 并记录回滚检查点、按需 drain 旧 worker、单次 helm upgrade 和发布后现网验证，tag 或 helm diff 前无需二次确认。仅遇重大异常或越权时硬停升级人工，包括类型检查或构建失败、必需密钥或变量缺失导致启动或 fail-closed 风险、破坏性 diff 或数据丢失风险、DB 迁移失败、Pending 或 CrashLoopBackOff Pod、发布后系统性异常，以及未授权的 npm/CLI 发包或私有集群升级"
source: "user_instruction:2026-11-24"
created_at: "2026-11-24"
verified_at: "2026-11-24"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0015"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "Git 与 PR 交付纪律（更新外部 PR 合入规则）：commit 与 squash 标题统一英文语义化写法（如 feat:/fix:），PR 描述与评论统一用中文；更新 PR 分支统一 rebase 最新 main 后 git push --force-with-lease（严禁反向 merge main 进特性分支），合入统一 squash 保持线性历史；己方 PR 复审结论用普通评论，外部 PR 发正式 review。同事外部 PR 未经用户批准前默认只审不修不代合；但只要用户明确 Approve（含对话确认或看板点击 Approve PR），即意味着同时授权由独立 Merger 在通过 merge-gate 后将标题规范为英文语义化格式并直接执行 Squash 合入 main，无需二次询问是否合并。"
source: "user_instruction:2026-11-25"
created_at: "2026-11-25"
verified_at: "2026-11-25"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0016"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "本机已 settle/已归档历史 T3 worktree 的磁盘清理属于 Orchestrator 常规运维职责：当根分区可用空间偏低（如 <20 GiB）或历史 worktree 累积过多时，先核对未 settle 线程白名单，再派发目标项目 root 模式的轻量运维线程（Neon low / Sol low）安全删除已结束 worktree 并执行 git worktree prune，严禁删除活跃线程 worktree 或触碰主仓代码，无需卡等用户手动清理。"
source: "user_instruction:2026-11-26"
created_at: "2026-11-26"
verified_at: "2026-11-26"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0019"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "所有 GitHub PR 写操作（创建 PR、review、评论、编辑、合并）统一使用本机 `gh` CLI（`gh pr create` / `gh pr review` / `gh pr comment` / `gh pr merge`），严禁使用 T3 Code 内置的 `pull_request_create` / `pull_request_review` / `pull_request_comment` / `pull_request_merge` MCP 工具（因 T3 绑定了用户的另一个 GitHub 账号）。所有 Implementer / Merger 派发提示词必须显式注明此规则。"
source: "user_instruction:2026-12-07"
created_at: "2026-12-07"
verified_at: "2026-12-07"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0020"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "按需形式化验证纪律（不强求普通 CRUD，聚焦高风险状态机与核心边界）：当任务涉及复杂状态机、并发/异步协议（如租约/锁/重试/取消/HITL/Worker 重启交错、DB 与 SpiceDB 双写一致性）、高复杂度权限/策略规则或 Rust 核心安全边界时，应先收紧第 1~3 层（类型不可表达非法状态、显式状态转移表、静态 lint 门禁与属性/集成测试），并在必要时引入第 4 层形式化验证（并发状态机与协议优先用 TLA+/TLC 及 trace validation；策略/决策表/Rust 边界优先用 Z3 或 Kani）。派发此类 Implementer 任务与独立 Reviewer 复审时须显式核验状态转移完备性、并发不变量及是否需要补充形式化模型/求解验证。"
source: "user_instruction:2026-12-08"
created_at: "2026-12-08"
verified_at: "2026-12-08"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0021"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "模型派发收敛与反过度防御纪律（2026-12-11 复盘定案）：(1) 主协调固定用 antigravity / gemini-4-neon，严禁切 GPT 当协调者；(2) 复杂架构/核心后端实现与默认独立只读 Review 保留 codex / gpt-6.2-astra，其余常规功能/清理/前端实现优先派 gemini-4-neon (high)，不再默认派 gpt-6.2-sol；(3) 严禁未经要求新增 Feature Flag、环境变量模式开关（如 legacy/shadow/unified）、单租户灰度开关、Shadow 双跑比对或兼容历史错误逻辑的分支；(4) Orchestrator 转发 GPT Review 意见前必须过滤掉防御性编程建议（只转发真实正确性/安全/契约缺陷）；(5) 一次性运维/回填禁止造重型签名包或锁内重复快照，连续 blocked 2 轮立即停手给极简方案。"
source: "user_instruction:2026-12-11"
created_at: "2026-12-11"
verified_at: "2026-12-11"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0022"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "同事/外部 PR 批准即合并规则：当用户明确 approve 一个同事/外部 PR 后（在锁定 head_sha 通过独立复核与 merge-gate 的前提下），立即连续执行本机 `gh pr review --approve` 与独立 Merger squash 合并到 main，不再单独询问合并确认。"
source: "user_instruction:2026-12-11"
created_at: "2026-12-11"
verified_at: "2026-12-11"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0023"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "Orchestrator 低延迟与防队列积压纪律（2026-12-11 定案）：(1) 看板 github-poller 对已有活跃 Worker 回调的自有 PR（in_progress/reviewing/merging）静默 github_pr_synchronized，仅对外部/同事 PR 与人工按钮触发 webhook；(2) 并行自研 PR 并发度控制在 ≤3-4 条并错峰排程共享冲突文件（如 authorization-review.md、Dockerfile）；(3) 单轮只处理当前单条回调、减少全量 t3_thread_list 扫描；(4) 任何 Reviewer/Merger/本轮完成的 Implementer 线程一回调立即 settle（后续需要时 t3_thread_send 自动唤醒）；(5) 协调线程超 40-50 轮后及时 /compact 或换新置顶线程。"
source: "user_instruction:2026-12-11"
created_at: "2026-12-11"
verified_at: "2026-12-11"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0024"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "模型升级切换至 gpt-6.3-astra（2026-12-12 定案）：全面停用旧版 gpt-6.2-astra 与 gpt-6.2-sol。(1) Orchestrator 仍固定用 antigravity / gemini-4-neon；(2) 默认实现与默认独立 Review 全面升级使用 codex / gpt-6.3-astra（首审与复杂实现 reasoningEffort: high，增量复审 medium）；(3) 严格保持跨 provider 复审隔离：gpt-6.3-astra 实现的 PR 由 antigravity / gemini-4-neon（high 首审 / medium 增量）独立复审，gemini-4-neon 实现与外部/同事 PR 由 codex / gpt-6.3-astra 独立复审；(4) 独立 Merger 保持 gemini-4-neon low。"
source: "user_instruction:2026-12-12"
created_at: "2026-12-12"
verified_at: "2026-12-12"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0025"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "数据库与数据平面隔离红线（2026-12-12 定案）：(1) 1 PR 最多 1 个纯 DDL 迁移，严禁在 DDL SQL 内混入重型数据回填，数据迁移必须写为独立可续跑分批脚本；(2) 所有 SQL 与迁移必须兼容目标生产数据库版本（如生产 PG 15 禁用 PG 16+ 专属函数），合前必须核对最新 main 迁移序号防撞号；(3) 严禁在控制面主库（DATABASE_URL）中创建租户自定义 Schema、动态表/索引、动态 Role 或高频同步锁，必须显式配置独立数据平面库并 fail-closed，绝不允许 fallback 到主库。"
source: "user_instruction:2026-12-12"
created_at: "2026-12-12"
verified_at: "2026-12-12"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0026"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "外部/同事 PR 协作偏好（2026-12-12 定案）：(1) 发现核心设计、权限边界或较大缺陷时，先经反过度防御过滤并草拟中文意见，用户确认后由本机 gh 发 REQUEST_CHANGES 让原作者修复；(2) 若仅剩主分支冲突、迁移重号或几行边界小修，可向用户建议直接接管收尾——获批后在同仓分支用 git merge origin/main（严禁 force-push 改写同事提交历史）修完，经跨 provider 独立复验与 merge-gate 后直接 approve + squash 合并并保留同事原分支。"
source: "user_instruction:2026-12-12"
created_at: "2026-12-12"
verified_at: "2026-12-12"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0027"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "只读进度查询快路径（2026-12-12 定案）：回答“目前任务进展如何”或看板/待办查询时，优先单次调用 ./scripts/zstack status 或直读 tasks/BOARD.md（<50ms），严禁扫描 tasks/archive/、严禁逐个读取全部 tasks/active/*/state.json，也禁止在只读问答时对所有卡片做远端 T3/GitHub 核对；仅在派发或写操作前对目标单卡做增量核对。"
source: "user_instruction:2026-12-12"
created_at: "2026-12-12"
verified_at: "2026-12-12"
ttl_days: 180
status: "active"
superseded_by: null
```

```yaml
id: "mem-pref-0028"
scope: "global"
kind: "preference"
confidence: "verified"
summary: "平台纯粹性与反过度防御独立审计纪律（2026-12-13 定案）：(1) 每次 PR 评审必须先做平台级批判性思考——严禁为了某个特定应用/控制台页面在平台开放接口里拼装无真实领域绑定关系的聚合接口、UI 专属控制字段（如按钮开关/视图可见性）或单应用特殊逻辑，应用侧应基于真实平台原语自行组合查询；(2) 对近期经过多轮 AI（尤其是 gpt-6.2-sol）评审的 PR 必须单独审查“防御性过高/过度工程”问题（如十几字段 HMAC 游标、冗余中断读包装、猜测性二次复读/并发防线、无必要兼容分支与数千行防御性仪式代码），即使测试全绿也要敢于打回瘦身。"
source: "user_instruction:2026-12-13"
created_at: "2026-12-13"
verified_at: "2026-12-13"
ttl_days: 180
status: "active"
superseded_by: null
```
