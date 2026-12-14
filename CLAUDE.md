@AGENTS.md

## 项目定位

**dream-core** 是 **One Work** 平台的本地后端服务（Rust），编译产物为单个可执行文件 `dreamcore`。本项目最初基于一个上游开源项目二次开发，**现已完全独立成自有平台，不再跟随或合并上游**，技术与协议层统一使用小写前缀 `dream`。

> **代码溯源**：本仓库 2026-08-23 由一次性快照建立（不含 `.git` 历史），来源是拆分三仓之前
> 的旧后端仓库。中转用的临时目录已经废弃，**不要再去找它**；这里就是唯一的真相。

> **新会话/新 AI 首读**：本仓库持久化数据迁移的详细过程（改了哪些文件、发现的真实 bug、
> 迁移文件生命周期踩坑）记录在
> [session-2026-08-23-dream-rebrand-data-migration.zh-CN.md](./docs/guides/session-2026-08-23-dream-rebrand-data-migration.zh-CN.md)；
> 跨仓完整叙述（含前端 bug 与 CodeMirror 排查）见 dream-ui 同名文档。本 CLAUDE.md 只保留
> 长期有效的规则，过程性细节请去读那份文档。

> **2026-12-14（用户自己的 `~/.claude` 被隔离目录藏掉 + 单机工具边界）**：①provider 桥接生效时我们把 `CLAUDE_CONFIG_DIR` 指向隔离目录（防用户真实 `settings.json` 的 `env` 覆盖桥接注入的 `ANTHROPIC_BASE_URL`），但这个变量**整体替换**配置目录，而住那儿的不全是设置——`CLAUDE.md`（用户级记忆，Claude Code 每轮读进系统提示）和 `agents/`（自定义子代理）也在里面。于是**同一个人直接用 Claude Code 常驻指令每轮都在，换成走本应用就被悄悄丢掉**。新增 `factory/claude_user_assets.rs` 每次拼桥接 env 前镜像这两样（单向、每次刷新、删了跟着删）；`settings.json` 与 `.claude.json` **刻意不复制**（前者正是隔离要防的，后者会把应用与用户的 MCP 注册表混成一盆），各有护栏测试。`user_claude_home()` 认用户自己设的 `CLAUDE_CONFIG_DIR`——他搬过家的话拿 `~/.claude` 去镜像等于用空目录盖掉真东西。②助手规则改走 `session/new` 的 `_meta.systemPrompt`（见同日另一条）。③**单机工具调用边界**：`permission_router.rs` 的 `tool_call_security_gate` 一直在个人版里跑，但 `ToolSecurityPolicy` 只能由企业服务器同步，单机用户没有任何入口 ⇒ 策略恒空、全部放行。`ToolSecurityPolicy` 加 `allowed_hosts`；新增独立的 `LocalToolPolicy`（**两个槽位不能合并**：公司策略每次同步整体替换，全默认 body 在那边是合法的「不执行」指令，并进去的东西下次同步就没了）；存储走客户端偏好键 `toolSecurityLocalPolicy` + `GET/POST /api/tool-security/local-policy`；**网关在进程首次调用时读一次**（`ensure_local_policy_loaded`）——只在别处推过之后才生效的护栏等于没有；会话级作用域读 `conversation.extra.allowedHosts`，**只能收紧不能放宽**（会话是智能体能被说服去创建的东西）。白名单只检查带协议头的网址，这条限制写在拒绝文案里（裸主机名和 `config.release.json` 不猜 TLD 分不开）。⚠️ 复查自己代码时发现并修掉：`conversation_allowed_hosts` 原本对**每一次**工具调用都查库，现在先 `hosts_in_text` 判一次、为空就跳过。详见 dream-ui [session-2026-12-14-compaction-drift-and-webbridge-triage.zh-CN.md](https://github.com/gaogg521/dream-ui/blob/main/docs/guides/session-2026-12-14-compaction-drift-and-webbridge-triage.zh-CN.md)。

> **2026-12-14（ACP 助手规则改为每轮注入）**：助手规则对 ACP 会话走 `conversation.extra.preset_context`，此前只被 `capability/first_message_injector.rs` 拼在 **`session/new` 之后那一条** prompt 前面（`AcpSession::pending_session_new_prelude` 一次性标志，注释明确写 resume 路径不注入）。于是规则是**会话正文里的一行普通文本**：①桥接 CLI（Claude Code）自己压缩历史时会把它连同首条消息一起吃掉——用户实测三天内「只做 B 站」的会话每压缩一次就跑去发别的平台；②重启 resume 之后干脆整条会话都不带规则。新增 `manager/acp/hooks.rs::AssistantRulesHook`，注册在 `SessionNewPreludeHook` **之前**，用 `has_pending_session_new_prelude()` **peek 而不 take** 让开首轮（否则会出现两个 `[Assistant Rules]`），之后每轮重新注入；技能索引**刻意不跟着每轮重发**。块加在最新那条用户消息开头，更早的消息逐字不变，所以 prompt 缓存前缀不受影响，代价是该块 token 每轮各付一次（用户在「每轮注入」和「只在压缩后补一次」之间明确选了前者）。⚠️ `tests/prompt_pipeline_integration.rs` 里 `second_prompt_is_passthrough` / `resume_path_does_not_inject` 两个既有测试**断言的正是这个缺陷**，而且该文件的 `make_pipeline()` 当时和 `agent.rs` 的注册不一致——测试管线必须和生产注册（含顺序）对齐，否则每条断言都是在说一个没人跑的管线。⚠️ **归因教训**：用户报告把它归到 `dream-engine-agent/src/compact/prompt.rs`，引文逐字准确但**那条路对 ACP 根本不跑**（Claude Code 自己压缩，适配器 `idle-compaction.js` 只负责触发 `/compact`）；之所以误判，是因为 dream-engine 的注入语照抄了 Claude Code，**同一条字符串同时存在于我们和上游，就不能用来定位是谁跑的**。详见 dream-ui [session-2026-12-14-compaction-drift-and-webbridge-triage.zh-CN.md](https://github.com/gaogg521/dream-ui/blob/main/docs/guides/session-2026-12-14-compaction-drift-and-webbridge-triage.zh-CN.md)。

> **2026-12-13（渠道插件终态上报 + `quick_check` 不再冒充告警）**：①渠道插件的后台连接任务放弃重连后只 `break`，**此外什么都不变**——实例还在 manager 的 map 里、`status()` 还答 `Running`、`channel_plugins.status` 列还写着 `running`，UI 一直显示已连接。新增 `dream-core-channel/src/plugin_fault.rs` 的 `PluginFaultReporter` 挂在 `PluginCallbacks.fault` 上：放弃的那一支调 `fault.report(reason)`，插件 `status()` 走 `self.fault.apply(self.status)` 把 `Running` 重写成 `Error`（**只重写 `Running`**，否则用户停掉的插件会读成 `Error`），manager 的 watcher task 写库 `error` + 广播 `channel.plugin-status-changed`。同批把 `PluginStatusResponse.connected` 的口径从「实例在 map 里」改成「实时状态是 `Running`」。②顺带发现 B4 那个「服务端正常关闭被当成终止」不止钉钉：Lark 一字不差；Slack / Discord 是方向相反的孪生缺陷——`Close` 帧把错误计数**清零**，秒断的服务端让上限和退避双双失效，死循环敲连接端点。统一抽到 `reconnect.rs`：`connection_was_productive(lived)`（30 秒）是四个插件共用的那一次判断。③`PRAGMA quick_check(1)` 的「告警阈值 1 秒」**是 sqlx 的默认值**（`sqlx-core-0.9.1/src/connection.rs:201`，本仓库从未覆盖），而这条语句按设计要读完每一页：本机 68 MB 真库实测 0.82 s，约 85 MB 以上必然越过 1 秒，于是**每个库长大了的用户每次启动都收到一条读起来像故障的 WARN**。改为在 `Database` 自己持有的单连接池上跑 + `disable_statement_logging()`，耗时由我们 `info!(elapsed_ms)` 如实记。⚠️ **第一版用裸 `SqliteConnection` 引入了真回归**：`Database::close()` 管不到它，恢复流程给损坏库改名时 Windows 报 `ERROR_SHARING_VIOLATION`（占文件的就是本进程），被既有测试 `recovery_rebuilds_after_corruption_surfaces_on_an_open_pool` 当场抓住——**在 Windows 上给一个会被改名的文件新开句柄，必须先回答谁来关它**。详见 dream-ui [session-2026-12-13-user-defect-report-triage.zh-CN.md](https://github.com/gaogg521/dream-ui/blob/main/docs/guides/session-2026-12-13-user-defect-report-triage.zh-CN.md)。

> **2026-11-20（ONNX Runtime 来源不再依赖 GitHub release，并升到 1.29.0）**：上游 `microsoft/onnxruntime` 仓库当天 404（release 下载全挂，企业镜像构建失败一次）。`scripts/onnxruntime-pin.txt` 现在每个目标列两个来源按序尝试、逐个校验 sha256：①自家 COS 镜像 `onework-1521070673/build-deps/onnxruntime/<版本>/<target>/<file>`（裸库文件，**写一次不覆盖**，换版本开新目录）；②PyPI 官方同版本 wheel（取 `onnxruntime/capi/` 下的库）。当前 **1.29.0**（`3a8a8fd`）；1.28.3（dreamcore ≤ v0.1.105 与企业 1.0.17/1.0.18 所用，只发过 GitHub release、PyPI 没有）仍镜像在 COS，pin 文件里留了注释行，降级=换回那几行。`ort` rc.13 写给 1.28，1.29.0 实测可用：Windows 过 `local_embedding_fresh_install`，企业镜像（run 44750308857，`sha256:1e8acbd1…`）里 `GET /api/one/devops/rag/health` 真实嵌入返回 384 维。**换库必须做这两项真实验证**：工作流自带冒烟只跑 `--help`，不加载 ONNX，CI 绿不等于库可用。详见 docs/guides/session-2026-11-20-model-prices-and-proxy-cache-metering.zh-CN.md 末节。

> **2026-11-20（企业模型价格表 + 通道缓存计量）**：企业通道缓存读取恒为 0 的根因是代理漏认 `prompt_tokens_details.cached_tokens` / `prompt_cache_hit_tokens`（`05d006f`）；价格改为独立的 `one_model_prices` 表（按模型名存、计费单位 token/image/second/request、分辨率档位、每个价格自选 USD/RMB，**RMB 按固定常量 7 折成美元**，刻意没有汇率设置），所有计费路径统一查表；查价可走公司 LiteLLM/中转站再回落公开价格库（`price_catalog.rs`）。需要登录的来源**用管理员自己的浏览器**，不做服务端 Chromium。媒体用量的乘法一律饱和乘法（客户端上报的 count/duration 会溢出）。详见 [session-2026-11-20-model-prices-and-proxy-cache-metering.zh-CN.md](./docs/guides/session-2026-11-20-model-prices-and-proxy-cache-metering.zh-CN.md)。

> **2026-10-17（ONNX Runtime 改为运行时加载）**：知识库的本地嵌入（`fastembed`→`ort`）曾用 pyke 预编译的**静态**库，v0.1.88 发版 4 个平台链接失败（Linux 要 glibc 2.38、Windows 要动态 CRT、macOS Intel 没有预编译库）。现在 `dreamcore` 不链接 onnxruntime，微软官方 1.28.3 共享库随包放在二进制旁边、首次用时加载（`dream-domain-devops/src/onnxruntime.rs`；`scripts/fetch-onnxruntime.*` + `onnxruntime-pin.txt`）。**别把 `ort` 改回 `download-binaries`。** macOS Intel 没有库，本地嵌入不可用（要配远程端点）。详见 [session-2026-10-17-onnxruntime-dynamic-loading.zh-CN.md](./docs/guides/session-2026-10-17-onnxruntime-dynamic-loading.zh-CN.md)。

> **2026-10-09（外部安全测试 21 项）**：`52c6502` `60bd2a7` `af52674`。逐项状态（含报告判断错的根因）在
> dream-en `docs/security-fix-status-2026-10-09.zh-CN.md`。长期有效的结论：①两个平面的 CORS **不再允许
> credentials**（桌面端远程调用走 Bearer、不带 Cookie，凭证 CORS + 回显 Origin 等于任何网页都能读管理员响应）；
> ②`one_sso_providers.config` 的密钥字段用 `encv1:` 信封加密，`SsoService::with_secret_key` 必须接上，
> 存量明文启动时幂等迁移；③OAuth `state` 绑定 `dream-sso-state-<渠道>` Cookie，回调主机与请求主机不同会先跳到
> 回调主机；④MFA：开强制前校验操作者已绑定（409 `MFA_SELF_NOT_ENROLLED`）、绑定挑战 30 分钟且重签沿用待确认密钥、
> 系统管理员在有企业时也能过 `RequireSsoAdmin`、应急 `dreamcore --data-dir <d> resetmfa`（`--data-dir` 是全局参数，
> 写在子命令前）；⑤MFA 审计 INSERT 曾经重复粘贴、错误被 `let _ =` 吞掉，审计表永远 0 行——**审计/日志类写入失败
> 至少要 warn**；⑥初始管理员密码只进 `INITIAL_ADMIN_PASSWORD.txt`，不进日志。

> **2026-09-29（语音转字：阿里云托管默认 + 删除 Deepgram）**：新增 `SpeechToTextProvider::Hosted`
> 走 broker（`dream-trial-broker` mode D，仿照 mode C 联网搜索——真实 vendor key 不进客户端），
> **彻底删除** `Deepgram`/`DeepgramSpeechToTextConfig`/`stt_deepgram.rs`/`stt_stream_deepgram.rs`
> 整条代码路径。`load_stt_config` 在"两个 preference key 都查不到"（用户从没碰过语音设置）时，
> 如果这套部署配了 `DREAM_TRIAL_BROKER_URL`（打包版天生有）就直接返回 `{enabled:true,
> provider:Hosted}`——前端必须同步这个默认值，否则会出现"设置里显示已启用、点麦克风却提示未
> 配置"。⚠️**只处理"键不存在"是不够的，这条当天就翻车了**：语音面板从 v3.0.0 起就随正式版发布，
> 旧版默认写的就是 `{provider:'openai', base_url:'', api_key:''}`，用户拨一下总开关就落盘。这条
> 记录**存在**，所以跳过零配置分支，被按字面当官方 OpenAI 端点 → `STT_OPENAI_NOT_CONFIGURED`；
> `provider:'deepgram'` 则直接反序列化失败落进 malformed 分支 → `STT_DISABLED`。已补
> `is_legacy_unusable_config`：键存在但命名的来源本构建已无法提供（`deepgram`，或 `openai` 且
> base_url/api_key 双空）等同未配置 → 走 hosted；**刻意排除"空 base_url + 真实 api_key"**（那用户
> 的官方 OpenAI 现在还能用，挪到共享托管额度上才是回归）和带 `modelProviderId` 的。判据：任何
> "没配置就给默认值"的逻辑都要分别回答「记录不存在」和「记录存在但已不合法」。阿里云 `qwen3-asr-flash` **不是**走 OpenAI 兼容的 `/v1/audio/transcriptions`（实测
> 404），真正能用的是 DashScope 自己的 `multimodal-generation` 聊天式接口，音频塞 `data:` URI；
> 静音返回空 `content` 数组（没有 `text` 字段，是合法结果不是错误）。顺带修了 `stt_openai.rs` /
> `stt_stream_openai.rs` / `stt_stream.rs` 的一个真实 bug：三处都不分来源强制要求 `api_key`
> 非空，但设置 UI 对自定义 base_url 明确把 Key 标成可选（自建服务常不鉴权）——改成只有官方
> endpoint（`base_url` 为空）才强制要求。`cargo test --workspace` 全量跑两轮才归零：第一轮抓出
> `dream-core-app/tests/{shell_e2e,stt_stream_e2e}.rs` 里两个还在用 `"provider":"deepgram"`
> JSON 字面量的 e2e 测试（枚举变体删除后编译期测不出来，运行时反序列化失败才暴露）+
> `dream-core-shell/src/stt_stream.rs` 一个断言"空 key 必须被拒绝"的旧测试（跟本轮修复的方向
> 正好相反，得改）+ 1 个跟本次无关的预存失败（`dream-core-db` 品牌图标路径断言还停在改名前的
> 值）。完整跨仓背景见 dream-ui 同名文档
> [session-2026-09-29-hosted-stt-and-legacy-provider-removal.zh-CN.md](https://github.com/gaogg521/dream-ui/blob/main/docs/guides/session-2026-09-29-hosted-stt-and-legacy-provider-removal.zh-CN.md)。

> **2026-09-22（安全审计+四项修复）**：四路并行审计 dream-ui/dream-core+engine/dream-en/
> dream-trial-broker，确认的真实问题里落在本仓库的一项已修：`mcp_servers.transport_config`
> （stdio env、SSE/HTTP headers，常带 token）和 `oauth_tokens.{access_token,refresh_token}`
> 之前明文入库，和同库的 Provider API Key/MFA 密钥加密标准不一致。新增版本化字段信封
> （`encrypt_field`/`decrypt_field`，`encv1:` 前缀区分新老数据）+ 启动时跑一次幂等、可中断
> 的存量数据迁移（不能是普通 sqlx migration，因为加密密钥要等 `data_secret` 建好才能派生，
> 那已经在所有 schema migration 跑完之后）。顺带把 `should_attempt_recovery` 里"解密失败"
> 和"数据库损坏"分开，避免密钥不对时把数据库当成损坏的重建掉。4625 个测试全过。
> ❗ **部署 trial-broker 的限流修复时发现该仓库生产环境落后本地好几个 commit**——「测试
> 通过」记的是本地验证，不是线上状态，两者不能划等号；以后确认某个 broker 功能是否线上
> 生效，必须用 checksum 逐文件比对实际部署的代码，不能信任何一条"完成"记录。完整报告见
> [session-2026-09-22-security-audit-and-fixes.zh-CN.md](./docs/guides/session-2026-09-22-security-audit-and-fixes.zh-CN.md)。

> **2026-09-21**：「队长堆了 N 条无效排队」**至少有三个互不相干的根因**——陈旧信号卡住、
> 服务商额度拒绝、闲置通知无限增长。用户装了带 09-18 修复的包后报"没解决"，查下来是第三个：
> `mark_idle` 在每个成员每轮结束时无条件往队长信箱写一条 `"idle"`，队列按**成员活跃度**
> 而不是按"有多少他能处理的事"增长，还把真实汇报挤出队长的上下文。
> ❗ 判断"修复装没装上"**别看时间戳，直接在二进制里 grep 那次修复的独有字符串**。
> 已做：源头按槽位去重 + 停止时清掉闲置通知并让队长广播问一圈（只丢 `IdleNotification`，
> 成员汇报是 `Message` 一条不动）。区分表与排查路径见
> [session-2026-09-21-leader-queue-backlog.zh-CN.md](./docs/guides/session-2026-09-21-leader-queue-backlog.zh-CN.md)。

> **2026-09-18**：上下文窗口默认 200k → **1M**、80% 自动压缩，且服务商说"prompt 太长"时
> 能自愈（收窄→压缩→只重试一次）。**阈值的权威定义在 dream-engine**，先在 dream-core 打
> 补丁是走了弯路——同一条规则写两处，独立 CLI 还完全没修到。
> ❗ 三个绝对值缓冲都是按 200k 调的：8k 窗口下**紧急阻断线比 80% 触发点还低**，压缩永远
> 跑不起来；改任何阈值都要重查 `trigger < emergency`。
> 同批修了团队调度三个 bug（finalize 去重形同虚设、失败被吞 5 秒、陈旧信号把槽位卡在
> "正在处理中"），并新增**服务商因额度拒绝时暂停整个团队**——原来它会拿队列撞墙、把真实
> 排队消息 `mark_read` 丢掉，还往队长信箱灌通知（用户现场：一夜堆了 87 条，活儿已经没了）。
> 详见
> [session-2026-09-18-team-provider-spend-block.zh-CN.md](./docs/guides/session-2026-09-18-team-provider-spend-block.zh-CN.md)。

> **2026-09-18（第三轮品牌 sweep）**：这轮的教训是**改多了比改漏了危险**。批量改名
> 把密钥派生的域分隔前缀、SSO deep-link 允许列表、11 个 domain 迁移的 `WHERE` 子句、
> 两个 `serde(alias)` 和扩展 manifest 的 `engine` key 一起改掉了——每一条都会让存量
> 用户彻底不可用，而且**实现和断言被一起改绿，测试拦不住**。全部已还原或改成
> 「新值写入 + 旧值兼容读」。新增 `crates/dream-core-common/tests/brand_residue.rs`
> 作为长期护栏（`PINNED_VALUES` 是不可改值的权威清单，迁移目录与迁移状态 fixture
> 整体豁免）。**任何一次批量改名之后，必须跑一遍「消失的字面量」全仓差集审计**，
> 做法见
> [session-2026-09-18-brand-sweep-and-the-compat-layers-it-broke.zh-CN.md](./docs/guides/session-2026-09-18-brand-sweep-and-the-compat-layers-it-broke.zh-CN.md)。

> **2026-09-01**：上游品牌残留全量清理 + `onework.exe` 定名 + moltbook 移除。
> 运行时契约（READY/LISTENING 标记、`x-dream-*` 头、`[[DREAM_FILES]]`、日志文件名、
> `DREAMCORE_BOOTSTRAP_SECRET`）全部按「新值写入 + 旧值兼容读」处理；身份模式枚举变体
> 改 DreamPro 但 legacy wire 值用 serde/sqlx/clap alias 钉死；自动更新默认仓库从上游
> 改为本仓库；`resolve_model` 的旧值比较、Dockerfile/compose 旧环境变量名三个真实 bug
> 顺手修复。保留清单与踩坑详见
> [session-2026-09-01-brand-residue-cleanup-and-onework-rename.zh-CN.md](./docs/guides/session-2026-09-01-brand-residue-cleanup-and-onework-rename.zh-CN.md)。

> **2026-08-27**：`dream`（1ONE CLI）类型会话的上下文/token 指示器**从来没显示过**——唯一携带 token 计数的发射点只被独立 `dream-engine-cli` 调用，而进程内这条路把 `engine.run_with_blocks()` 的
> 返回值直接丢掉了。已修：在 `Finish` **之前**发一帧 `AcpContextUsage`。
> ❗ 引擎的 `input_tokens` **含**缓存读写，而渲染层同名字段指的是缓存**没**覆盖的新输入（缓存命中率拿它当分母），直接透传会双算。详见
> [session-2026-08-27-dream-turn-usage-reporting.zh-CN.md](./docs/guides/session-2026-08-27-dream-turn-usage-reporting.zh-CN.md)。

> **2026-08-26**：媒体 MCP 的跨语言 env 契约在品牌迁移中被单边改名，导致生成的图片/视频
> 落到 app 数据目录而不是会话工作区（前端媒体卡片因此整个不渲染）。同批把上传根目录与数据
> 目录改成「读取回退别名」而非改名迁移。详见
> [session-2026-08-26-media-env-contract-and-path-aliasing.zh-CN.md](./docs/guides/session-2026-08-26-media-env-contract-and-path-aliasing.zh-CN.md)。

> **2026-08-25**："一键体验免费模型"（OpenRouter trial key）功能，dream-core 侧新增
> `POST /api/providers/trial-key`。本仓库的实现细节见
> [session-2026-08-25-openrouter-trial-model.zh-CN.md](./docs/guides/session-2026-08-25-openrouter-trial-model.zh-CN.md)，
> 跨三仓（含新建的 `dream-trial-broker`）完整背景见 dream-ui 同名文档。
> **注意：功能默认关闭**——`DREAM_TRIAL_BROKER_URL` 环境变量尚未在任何地方配置。

> **2026-09-02**：上面那套是"模式 A"（broker 发限额上游 key）。新增"模式 B"（计量代理，
> 给不能限额 key 的中转站如宝云用）：`MeteredAccessService` + `POST /api/providers/
> metered/{claim,quota,orders}`，broker 自己代理推理并本地计费。dream-core 侧细节见
> [session-2026-09-02-baoyun-metered-phase2.zh-CN.md](./docs/guides/session-2026-09-02-baoyun-metered-phase2.zh-CN.md)。
> **同样默认关闭**（读同一个 `DREAM_TRIAL_BROKER_URL`）；前端（Phase 3）未做。

## 三仓架构

| 仓库 | 角色 | 关键产物 |
| --- | --- | --- |
| **[dream-ui](https://github.com/gaogg521/dream-ui)** | Electron 桌面、React UI、WebUI 静态资源 | 安装包 |
| **dream-core**（本仓库） | Rust 本地服务，30+ 领域 crate | `dreamcore` 二进制 |
| **[dream-engine](https://github.com/gaogg521/dream-engine)** | Agent 引擎（CLI/TUI/Provider/工具） | `dream` 二进制，本仓库通过 `dream-engine-* = { git = "...", branch = "main" }` 依赖引入 |

推荐开发时三仓并列：

```text
dream/
├── dream-ui/
├── dream-core/     ← 本仓库
└── dream-engine/
```

改了 dream-engine 的代码后需要先推 dream-engine 仓库的 `main` 分支，再在本仓库 `cargo update -p dream-engine-*` 对齐依赖版本；改了本仓库代码后必须重编 `dreamcore` 并让 dream-ui 的 bundled 目录同步更新才生效（详见 dream-ui 的 [开发者上手指南](https://github.com/gaogg521/dream-ui/blob/main/docs/guides/fork-dev-onboarding.zh-CN.md)）。

## 品牌与技术身份分层

| 层级 | 值 | 说明 |
| --- | --- | --- |
| 用户可见产品名 | **One Work**（首字母大写、中间有空格） | 只在面向用户的文案/文档里出现；本仓库对外不直接展示品牌名，但错误提示等字符串若引用产品名，以此为准。**这个名字容易被口头/打字误传成 "OneWork"、"ONE WORK" 等变体，改动前以 dream-ui 的 `BRAND_DISPLAY_NAME` 常量实际值为准** |
| 技术/协议前缀 | **`dream`**（小写） | crate 名 `dream-core-*`/`dream-domain-*`、二进制名 `dreamcore`、Rust 枚举 serde 值、环境变量 `DREAM_*`、内部 HTTP 头 `x-dream-*` |

## 持久化线上取值改名的铁律（本仓库最容易踩的坑）

数据库枚举列、JWT claim、内部协议头这类**跨版本持久化或跨进程约定**的字符串，改名必须做兼容层，否则会破坏历史数据或跨仓协作：

- **Rust 枚举变体改名**：`#[serde(rename = "新值", alias = "旧值")]`，新值是当前规范线上值，旧别名保证历史数据仍可反序列化。参考 `dream-core-common::enums::AgentType`。
- **哈希派生的稳定 ID**（如 `AgentType::id()`）：改名前检查是否有代码把它当稳定值写死进种子数据（如 `builtin-assistants/assistants.json`）或断言；若有，需要在 `id()` 里对该分支硬编码冻结旧哈希，不能让改名连带改变 ID。
- **跨仓协议**（如内部 HTTP 头名 `x-dream-forwarded-origin`/`x-dream-client-ip`）：dream-core 的 `dream-core-auth::middleware` 与 dream-ui 的 `web-host/static-server.ts` 必须同步改，只改一边会让 WebUI 来源识别、客户端 IP 转发在运行时悄悄失效而不报错。
- **strict-match 的查找函数**（如 `resolve_agent_binding_from_rows`）：这类函数按精确字符串匹配 `row.agent_type == value`，不做别名归一化。任何地方硬编码传入旧值作为查找 key（例如某个"兜底找内置 agent"的调用点）都会在改名后悄悄查不到、返回空结果，且不报错——**这类 bug `cargo check` 测不出来，必须跑测试**，多个真实 bug（会话分叉功能、定时任务运行时类型推导）都是这样漏网的。
- 纯测试内部约定（fixture 里用来分支选择的字符串标签、非持久化的局部变量名）可以直接改，不需要兼容层。
- **改完不能只信编译通过**：本仓库有大量集成测试是运行时字符串比较，`cargo check --workspace` 甚至 `cargo test`（默认 fail-fast）都可能漏掉。批量改名后必须完整跑一遍 `cargo test --workspace`（或更快的 `cargo nextest run --workspace`），并且要跑到底、不能提前判定"看起来都过了"——workspace 有几十个 crate，某个未被前几轮触及的 crate 里可能还藏着引用旧值的测试断言。

## 个人版 / 企业版双构建（`enterprise` feature）

本仓库编译出两个版本，靠 `dream-core-app` 的 `enterprise` feature 区分（**默认关闭**）：

```powershell
just build                # 个人版
just build-enterprise     # 企业版
just check-editions       # 两个版本都编译一遍
```

同一个 crate、同一个二进制名 `dreamcore`——cargo feature 是构建期选择而不是第二个 target，所以两个版本不能同时存在于 `target/release`，打包时靠改名区分。

**被门控的 5 个 crate**（约 20,436 行）：`dream-domain-org` / `sso` / `enterprise` / `billing` / `platform`。个人版的依赖树里根本没有它们：

```powershell
cargo tree -p dream-core-app --edges normal | Select-String dream-domain
```

**刻意不门控的 2 个**：`dream-domain-devops` 与 `dream-domain-employee`。它们有真实的个人版消费者（超级助理的注册表与数字员工），而且 devops 的注册表写入在**单机模式下是合法的**——`require_registry_admin` 在没有 org 时返回 `Ok`。逐路由的归属盘点见 dream-en 仓库的 `docs/roadmap.zh-CN.md`。

### 改这块时的三条规则

1. **新增任何 `dream_domain_{org,sso,enterprise,billing,platform}` 引用，必须放进 `#[cfg(feature = "enterprise")]`。** 漏了会挂个人版构建——好在默认 feature 就是个人版，CI 的 `--workspace` 任务会拦住。**真正没人看的是反方向**：只在 `--features enterprise` 下才坏的改动，默认构建一路绿灯。CI 的 `enterprise-edition` 任务专门盯这个，本地收尾跑 `just check-editions`。
2. **验证必须包含 `cargo test --no-run`，不能只看 `cargo check`。** check 不编译 `#[cfg(test)]` 代码——本次改造里两个版本的 check 都是 0 错误之后，测试构建才暴露出 `routes.rs` 内联单测里还有三处 `dream_domain_billing` 引用。
3. **跨界 trait 一律用 `Option` + `None` 语义，不要写 no-op 实现。** 个人版 crate 定义、企业服务实现的那几个（`IpAllowlistGate`、`UsageRecorder`、`SendGate`、`ModelAllowlistGate`、`TenantResolver`）本来就都是 `Option`，`None` 分支的行为正好是个人版该有的（全部放行 / 不记录 / 回落 `DEFAULT_TENANT`）。

### 个人版身份 stub

`router/routes.rs::personal_identity_routes` 为个人版补了 11 个端点。桌面端每次启动都会问"我属于哪个组织"，而 **404 不等于"你不在任何组织"**——少了它身份入口会渲染成错误态而不是个人态。其中 `join`/`create`/`exit`/`switch`/`reset-local` 返回明确的"本版本不支持"：客户端模式下这些请求本来就被路由到远端企业服务器，不会落到本机。

## 测试

```powershell
cargo nextest run --workspace   # 推荐，比 cargo test 快很多
cargo test --workspace          # 也可以，但明显更慢
```

`cargo nextest` 需要先安装：`cargo install cargo-nextest --locked`。

统计失败数必须带 `--no-fail-fast`（`cargo test` 默认 fail-fast，lib 目标一挂就不跑后面的集成测试二进制，报出来的失败数会偏小）；`cargo nextest run` 本身没有这个问题。

## 数据库迁移

迁移文件按 crate 分别管理（如 `crates/dream-core-db/migrations/`、`crates/dream-domain-employee/migrations/`），应用启动时自动执行。**已发布的迁移文件历史内容不可修改**（会破坏 `_sqlx_migrations` 校验和，导致存量安装升级失败）——只能新增下一个编号的正向迁移。改 `migrations/*.sql` 后必须重新编译并让 dream-ui bundled 目录更新，否则桌面端仍跑旧 schema。
