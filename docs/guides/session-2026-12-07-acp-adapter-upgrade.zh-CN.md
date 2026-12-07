# 2026-12-07 内置 ACP 适配器升级与桥接修复

面向之后接手的 AI/开发者：今天做了什么、为什么、怎么验证、还剩什么。

## 结论速览

| 项 | 结果 | 提交 |
| --- | --- | --- |
| 内置 `claude-agent-acp` 0.58.1 → **0.115.0**（SDK 0.3.333 / Claude Code 2.1.333） | 已完成，真机验证 | dream-core `54ff3b5` |
| 内置 `codex-acp` 1.1.2 → **2.13.0**（`@openai/codex` 0.172.0，实装 0.174.0 时见下文） | 已完成，真机验证 | dream-core `54ff3b5` |
| Claude 桥接 `base_url` 带 `/v1` 导致 404 "模型可能不存在" | 已修复，真机验证 | dream-core `04b74a9` |
| Codex 回复中出现 "Model metadata ... not found" 警告文字 | 已过滤，真机验证 | dream-core `04b74a9` |
| 平台包缺失（npm 静默跳过）时重装一次 | 已实现，**仅单测，未真机复现** | dream-core `04b74a9` |
| dream-ui | **无代码提交**（bundled dreamcore 目录被 `.gitignore` 忽略） | — |

未发版、未 bump dream-ui 的 `dreamcoreVersion`。要进安装包，必须先按 `dream-ui/docs/guides/desktop-release-runbook.zh-CN.md` 发 dream-core 版本再改 pin。

## 一、适配器升级（`54ff3b5`）

只改了 `crates/dream-core-runtime/src/acp_tool_runtime/types.rs` 的版本钉与一条单测（`managed_acp_tool_versions_match_current_pins`）。

协议核查（只引用读过的源码，不凭印象）：
- 我们的客户端发 `initialize.protocolVersion = ProtocolVersion::LATEST = 1`（`dream-core-ai-agent/src/protocol/acp.rs:110`；schema 1.5.0 `src/version.rs:50`）。
- claude-agent-acp 0.115.0 的 `dist/serve.js` 按 initialize 版本路由，v1 客户端走 `dist/v1/acp-agent.js`。v1 handler 列表里没有 `session/set_model`，旧版 0.58.1 同样没有，无回归。
- **新约束**：适配器要求 Claude Code ≥ 2.1.328。`CLAUDE_CODE_EXECUTABLE` 指向更老的 CLI 会启动失败（`outdatedCliError`）。我们的 `native_cli` 只在用户版本**严格更高**时才替换内置，所以自动选择不会选到老版本；但用户手填的命令路径指向老 claude 会失败。
- codex-acp 2.13.0 读取的环境变量与 1.1.2 一致；模式字面量 `agent` / `agent-full-access` / `read-only` / `auto` 仍在。
- 破坏性变更：codex 2.0.0 的工具调用内容形状变化，所以工具调用渲染必须真机看，不能只看协议。

真机（Dev-2，之前的会话）覆盖：Claude 的 Write/Bash/Read、权限卡（3 个选项）、多轮 Edit diff、模式切换；Codex 的只读权限审批、写入提升、多轮上下文。`AskUserQuestion` 不在 Claude 工具列表里，因为我们没声明 elicitation，新旧版本行为一致。

## 二、三项后续修复（`04b74a9`）

### 1. Claude 桥接 `/v1`（`crates/dream-core-ai-agent/src/factory/acp.rs`）

- 根因：provider 行的 `base_url` 常以 OpenAI 风格的 `/v1` 结尾（例如 `https://openrouter.ai/api/v1`）。`resolve_claude_bridge_env` 原样注入 `ANTHROPIC_BASE_URL`，Claude Code 再拼 `/v1/messages`，变成 `/v1/v1/messages` → 404 → 界面显示 "模型可能不存在"。
- 修复：新增 `claude_bridge_base_url`，去掉结尾的 `/v1`（大小写不敏感，只去整段）。剥离时打 info 日志 `claude-bridge: stripped trailing /v1 ...`。
- 注意：本仓库自己的 Anthropic 探测 `dream-core-system/src/protocol.rs:249-250` 用的是 `{base}/v1/models`，所以存库的值语义上应是根地址。

### 2. Codex 元数据警告（`crates/dream-core-ai-agent/src/protocol/events/translate.rs`）

- 根因（已对源码核实）：codex `rust-v0.172.0` 的 `core/src/session/turn_context.rs` `maybe_emit_model_warnings_for_turn`，当模型 slug 不在内置目录时发出 `Warning`。codex-acp 2.13.0 的 `createWarningEvent` 对不声明 `session.notices` 的客户端，把它作为 `"Warning: {message}\n\n"` 的 agent 文本块推送，每轮都会出现在聊天里。
- 修复：精确匹配这一整块文本（允许尾部空白），丢弃并打 info 日志 `codex fallback model-metadata warning suppressed`。只匹配整块完整文本，模型正文里引用这句话不受影响。
- **没有**选择生成 codex 模型目录（`model_catalog_json`）：那会改变系统提示与行为，格式不对还会导致 codex 启动失败（`core/src/config/mod.rs:2382-2399`）。

### 3. 平台包缺失重装（`crates/dream-core-runtime/src/acp_tool_runtime/mod.rs`）

- 现象：首次 prepare 时 npm 静默跳过了约 416MB 的 `claude-agent-sdk-win32-x64`，`npm ci` 退出 0，校验（`validate_platform_binary`）正确拦下；重跑成功。
- 修复：`validate_platform_binary` 失败时打 warn，用同一组 `ci` 参数再跑一次（复用 npm 缓存），再校验。
- **未真机复现**：无法稳定触发 npm 静默跳过。以后要验证时，需要在空缓存下 prepare 并观察是否触发了重装分支。

## 三、真机验证方法与坑（重要，别重复踩）

### 3.1 Dev 跑的是哪个 dreamcore

- `bun run start:multi` 启动后端用的是 `dream-core/target/debug/dreamcore.exe`，**不是** `dream-ui/resources/bundled-dreamcore/`。
- 验证任何后端修复前，先确认运行中进程的路径和修改时间（`Get-CimInstance Win32_Process -Filter "Name='dreamcore.exe'"`），并 `grep -c` 一个新增的独有字符串（例如 `stripped trailing /v1`）。
- 今天就因为 debug 二进制是昨天的，验证白做了一轮。

### 3.2 启动时的桥接默认逻辑会覆盖你的配置

`dream-ui/packages/desktop/src/renderer/hooks/agent/useTrialBridgeDefault.ts`：
- `pickBridgeTarget` 优先选用户自己加的、启用且有可用模型的 provider；只有没有时才用试用 provider。
- `isAutoManaged`：未配置，或 enabled 且指向试用 provider，才会被改写。
- 所以要让桥接固定指向某个 provider，用一个**非试用** provider 即可（它不会被自动改写）。直接指向试用 provider 会被启动逻辑覆盖。

### 3.3 Claude 与 Codex 对 base_url 的要求不同

- Claude 桥接：根地址（`https://openrouter.ai/api`），或带 `/v1` 的地址（现在会被剥离）。
- Codex 桥接：必须是带 `/v1` 的地址（`https://openrouter.ai/api/v1`）。请求的是 `{base}/responses`，base 缺 `/v1` 时上游 404，报 `unexpected status 502 ... API error 404`。
- 今天的测试 provider：`prov_01a24eb4-85b3-7542-b0c4-bd897db70ae5`（base `…/api/v1`，Claude 与 Codex 都能用）。

### 3.4 CDP 驱动的注意点

- 用 CDP 点击侧边栏不稳定：点 "新会话" 可能落到已有会话，消息会发到默认引擎（1ONE CLI）。
- 更可靠的做法：直接调后端 HTTP。
  - 建会话：`POST /api/conversations`，body 为 `{"type":"acp","name":"...","extra":{"backend":"claude","agent_id":"2d23ff1c","agent_source":"builtin","session_mode":"default","current_mode_id":"default","thought_level":"default","default_files":[],"skills":[],"mcp_server_ids":[],"mcp_servers":[],"mcp_statuses":[],"session_mcp_servers":[],"is_temporary_workspace":true}}`。
  - Codex 用 `backend":"codex","agent_id":"8e1acf31"`。
  - 发消息：`POST /api/conversations/{id}/messages`，body `{"content":"...","files":[],"loading_id":"..."}`。
  - 读结果：`GET /api/conversations/{id}/messages?limit=20`，看 `type=text`、`status=finish`。

### 3.5 Windows 沙箱 error 267

- Codex 只读沙箱报 `CreateProcessWithLogonW failed: 267`。原因：DEV 是从 Claude 桌面应用（MSIX 包）里的 shell 启动的，%APPDATA% 被虚拟化到 `Packages\Claude_*\LocalCache`，沙箱账号看不到。这是测试环境问题，不是升级回归。

## 四、体积与打包（用户已定的方向）

- 安装包 `managed-resources` 约 1.1G（之前 808M，增加约 340MB；`du` 口径）。
- **没有旧版本残留**：目录里只有 `0.115.0` 与 `2.13.0`。
- 增量来自上游二进制本身：
  - `claude.exe`：`claude-agent-sdk-win32-x64` 0.3.205 解压约 247MB → 0.3.333 解压约 416MB（`claude.exe` 本体约 416MB）。
  - `codex.exe`：0.144.0 约 341MB → 0.172.0 约 417MB；`codex-code-mode-host.exe` 约 54MB → 80MB；包内新增约 19MB 语音组件。
- **用户明确决定：二进制必须直接内置，不做按需下载**（无翻墙网络的用户会装不上）。
  - 可接受的优化：包内压缩存储（gzip 后 claude.exe 约 190MB、codex.exe 约 138MB）、去掉冗余文件。这些要改打包与运行时解压，不在本次范围。
  - 不要把"首次启动下载"作为方案。

## 五、未完成 / 需要后续留意

1. prepare 重试分支没有真机复现（见 2.3）。
2. 用户手填命令路径指向 < 2.1.328 的 claude 会启动失败（新适配器硬要求）。当前没有前置检查，只能靠报错。
3. dream-core 的修复要进安装包：按 runbook 发版 → bump dream-ui pin。之前安装包仍是旧 dreamcore 的行为。
4. 验证用的 Dev-2 进程由本次会话启动，后端端口每次都会变，以 `dev.log` 为准。

## 六、过程记录

- 本次过程的详细笔记（含截图、证据目录）在仓库外：`C:\Users\allenzhao\AppData\Local\Claude-Data\claude_pzs8sxrjxfjjc\side-session-notes\local_9052ec4b-6366-431d-8542-309329c490e9\acp-adapter-upgrade-2026-12-07.md`。仓库内以本文为准。
