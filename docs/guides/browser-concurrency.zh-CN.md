# 内置浏览器的对话标识

Dream Engine 和 ACP 使用 `factory/session_mcp.rs` 中的 `browser_conversation_env`，为 `one-browser`、旧名 `aionui-browser` 和 `one-page-reader` 设置 `ONE_CONVERSATION_ID`。取值来自当前对话，不能沿用历史快照中的对话 ID。不要把它写进共享的 MCP 注册记录。

Dream Engine 在合并配置后注入。ACP 在数据库记录与会话快照两条 stdio 启动路径中覆盖同名环境变量。工具调用和正文读取必须使用同一对话标识。空白标识不会生成新条目。

桌面端负责并发上限、标签页归属与空闲回收。每个对话单独控制页面，登录状态共享。发布时需同时更新桌面端引用的 Core 版本。桌面验收步骤见 dream-ui 仓库的 `docs/guides/browser-concurrency.zh-CN.md`。

在 dream-core 根目录运行 `cargo test -p dream-core-ai-agent --lib factory::session_mcp`。联调时应确认两种引擎分别启动的浏览器与正文读取工具均收到当前对话 ID。
