# dipi 仓库级 Ponytail Audit 报告（中文）

- 审查对象：`/home/jinchk/jinchk/pi-work/dipi`（全部 7 个 crate，约 53k 行 `.rs`，含内联测试与集成测试）
- 审查类型：仓库级过度设计 / 可删复杂度审查（ponytail-audit）
- 审查范围：死代码、未使用字段/标志/依赖、单一实现抽象、重复实现、遗留迁移代码
- 明确不在范围：正确性 bug、安全、性能（如发现会在边界说明中单独提示，不计入删减）
- 本次只产出本报告：未修改 `dipi/` 中任何文件，未提交、未部署

## 审查方法

1. `cargo clippy --workspace --all-targets --offline` 当前无警告，因此问题集中在“编译器不会报”的地方：`pub` API、反序列化字段、仅在测试中使用的 helper、跨 crate 重复代码、Cargo 依赖。
2. 用脚本统计每个 `pub fn` 在“生产代码（去掉 `#[cfg(test)]` 模块）”与测试代码中的引用次数；引用为 0/1 的逐个人工核对调用链（排除 trait impl、`#[test]` 函数、`#[cfg(test)]` helper）。
3. 按函数体规范化文本查找跨文件完全重复的函数；再人工核对近似重复（语义相同、命名不同）。
4. 对每个结构体字段统计 `.field` 读取次数，结合 `serde` 序列化判断是否为协议字段（协议字段不列为可删）。
5. 对每个 `Cargo.toml` 依赖统计 crates 源码/测试中的引用，确认未使用后列出。

## 汇总

- 建议删减总量（估算）：**约 1,090 行**
- 可移除依赖（估算）：**14 条 crate 依赖**（另有 workspace 依赖表中的 `bytes`、`tracing` 两条可同时删除）
- 最大单项：MCP 的 resources/prompts 整条功能链（约 190 行）、dipi-core 的未使用 public API（约 250 行）、MCP 日志/状态死配线（约 120 行）

## 发现清单（按可删/可简化规模从大到小排序）

> 约定：`delete:` = 直接删除；`shrink:` = 用更短/共享实现替代。行数为估算值，用于排序参考。

| # | 类型 | 发现与替换方案 | 位置 | 估算行数 |
|---|---|---|---|---|
| 1 | `delete:` | MCP resources / prompts 整条功能链从未被调用：client 的 `list_resources`、`list_resource_templates`、`read_resource`、`list_prompts`、`get_prompt`、`list_paginated`、`request`；manager 的 `has_resource_capability`、`list_all_resources`、`list_all_resource_templates`、`read_resource`、`list_all_prompts`；`mock_mcp_stdio` 对应响应分支及相关集成测试断言。替换：无。 | `crates/dipi-mcp/src/client.rs`, `crates/dipi-mcp/src/manager.rs`, `crates/dipi-mcp/src/bin/mock_mcp_stdio.rs` | ~190 |
| 2 | `delete:` | `SessionManager` 未使用 public API：`append_custom_message`、`append_message_value`、`append_context_edit`、`list_all_session_files`、`by_id`、`set_leaf_id`。替换：无。 | `crates/dipi-core/src/session.rs` | ~61 |
| 3 | `delete:` | dipi-core 未使用 public helper：agent 的 `make_session_bundle`、`build_initial_system_message`、`default_thinking_for`；context 的 `skill_lines_for_prompt`、`make_system_message`、`load_settings_for_paths`、`system_prompt_text`；messages 的 `tool_result_message`、`assistant_with_text`、`text_blocks`。替换：无。 | `crates/dipi-core/src/agent.rs`, `context.rs`, `messages.rs` | ~121 |
| 4 | `delete:` | MCP 死日志/状态配线：`log_path` 参数链（runtime 永远传 `None`）、`append_log`、`format_log_line`、日志轮转、stderr tail 采集与 `stderr_tail()`；`McpServerStatus` 中只写不读的 `instructions`/`source_path`/`scope`/`server_info`/`stderr_tail` 及 `to_json`；`McpToolBinding` 的 `output_schema`/`annotations`/`exposure`；`McpManager::shutdown`、`McpClient::is_connected`、`validate_exposure_name`。替换：无。 | `crates/dipi-mcp/src/client.rs`, `manager.rs`, `crates/dipi-cli/src/runtime.rs` | ~120 |
| 5 | `delete:` | 从未被读取的结构体字段：`Settings` 的 `default_project_trust`/`quiet_startup`/`hide_thinking_block`/`enabled_models`/`extensions`；`RetryProviderSettings.max_retry_delay_ms`；`ProviderSettings.auth_header`；`ResourceLoaderOptions.include_project`；`SessionHeader.raw_version_missing`；`SessionInfo.parent_session_path`/`all_messages_text`（及 `parse_session_info` 中为它拼接全量消息的代码）；`ToolResult.terminate`；`Skill.base_dir`；`PromptTemplate.argument_hint`。替换：无。 | `crates/dipi-core/src/{config.rs,context.rs,session.rs,model_registry.rs}`, `crates/dipi-tools/src/types.rs`, `crates/dipi-skills/src/lib.rs` | ~75 |
| 6 | `delete:` | `extensions` 模块整体为空挂：`ExtensionHost` trait、`ToolCallHookContext/Result`、`ToolResultHookContext`、`NoopExtensionHost`，以及 `AgentSession`/`AgentSessionConfig.extensions`、`Settings.extensions`、runtime 接线；全仓无 `before_tool_call`/`after_tool_call`/`registered_tools` 调用点。替换：无。 | `crates/dipi-core/src/extensions.rs`, `agent.rs`, `config.rs`, `crates/dipi-cli/src/runtime.rs` | ~62 |
| 7 | `delete:` | MCP 配置中的死字段：`McpOAuthConfig` 整结构、`McpServerConfig` 的 `oauth`/`auth`/`protocol`、`LoadedMcpConfig.raw`；`merge_mcp_file` 的 `scope` 参数（函数内直接 `let _ = scope;`）。OAuth 在 README 已声明 out of scope。替换：无。 | `crates/dipi-mcp/src/config.rs` | ~45 |
| 8 | `delete:` | tui-state 对旧 `tui-layout.json` 的迁移兼容代码：`legacy_tui_layout_prefs_path_in`、`read_layout_prefs_file`、`load_tui_state_with_migration` 及对应测试。替换：无（只保留统一 `tui-state.json` 读写）。 | `crates/dipi-cli/src/tui.rs` | ~45 |
| 9 | `delete:` | 未使用的 Cargo 依赖 14 条，见下方“依赖清理清单”。替换：无。 | `crates/*/Cargo.toml`, `Cargo.toml` | ~15 |
| 10 | `delete:` | dipi-ai 未使用 public 函数：`builtin_provider_defaults`、`messages_contain_images`、`to_lower_headers`、`model_object_json`。替换：无。 | `crates/dipi-ai/src/models.rs`, `src/api/mod.rs`, `src/types.rs` | ~46 |
| 11 | `delete:` | dipi-core 未使用 public 函数：`compaction::compact`、`compaction_meta_value`、`validate_models_file_schema`、`resolve_relative`、`default_agent_dir`、`parse_tool_arg_list`。替换：无（agent 已走自己的 compaction 流程）。 | `crates/dipi-core/src/compaction.rs`, `model_registry.rs`, `tools_registry.rs` | ~36 |
| 12 | `delete:` | dipi-tools 未使用项：`validate_required_object`、`Tool::execution_mode` 默认方法、`ALL_BUILTIN_TOOL_NAMES` 常量（与 `all_builtin_tools()` 重复维护）。替换：无。 | `crates/dipi-tools/src/lib.rs` | ~23 |
| 13 | `shrink:` | `home_dir` 在 4 处重复实现（core/config、tools/write、mcp/config、skills/lib），`debug_log` 和 `tui_config::read_token_file` 又各自重写 `~` 展开。替换：抽出一个共享的 `home_dir` / `expand_tilde` helper 复用。 | `crates/dipi-core/src/config.rs`, `crates/dipi-tools/src/write.rs`, `crates/dipi-mcp/src/config.rs`, `crates/dipi-skills/src/lib.rs`, `crates/dipi-cli/src/debug_log.rs`, `crates/dipi-client/src/tui_config.rs` | ~55 |
| 14 | `shrink:` | `find_session_by_id` + `list_files_recursive` 重复了 `session.rs` 的 `resolve_session_path` / `list_jsonl_files` 的扫描逻辑，并且对同一文件连续两次 `parse_session_info`。替换：复用已有扫描函数并一次解析同时判断精确/前缀匹配。 | `crates/dipi-cli/src/runtime.rs`, `crates/dipi-core/src/session.rs` | ~30 |
| 15 | `shrink:` | `response_success` / `response_error` 在 `modes.rs` 与 `server.rs` 完全重复（各约 13 行）。替换：保留一份共享函数。 | `crates/dipi-client/src/modes.rs`, `crates/dipi-cli/src/server.rs` | ~26 |
| 16 | `shrink:` | `config_shell_command` 在 `model_registry.rs` 与 `mcp/config.rs` 完全重复；`deep_merge_value` 与 `config::deep_merge` 重复。替换：复用同一实现。 | `crates/dipi-core/src/model_registry.rs`, `crates/dipi-mcp/src/config.rs`, `crates/dipi-core/src/config.rs` | ~28 |
| 17 | `shrink:` | `close_open` 在 `openai_responses.rs` 与 `openai_completions.rs` 中完整重复（21 行）。替换：抽成共享状态 helper。 | `crates/dipi-ai/src/api/openai_responses.rs`, `openai_completions.rs` | ~21 |
| 18 | `shrink:` | `resolve_prompt_arg` 与 `resolve_text_or_file` 都在做“文件存在则读内容，否则当文本”的相同解析（前者多 `~` 展开）。替换：合并为一个函数。 | `crates/dipi-core/src/context.rs` | ~18 |
| 19 | `shrink:` | `resolve_settings_paths` 自行拼装绝对/相对/tilde 路径，重复了 `resolve_skill_path` / `normalize_path` 的职责。替换：复用现有路径解析。 | `crates/dipi-cli/src/runtime.rs` | ~15 |
| 20 | `shrink:` | `modes::is_image_path` 与 `presentation::attachments::image_mime_for_path` 映射完全相同。替换：复用后者。 | `crates/dipi-client/src/modes.rs`, `presentation/attachments.rs` | ~14 |
| 21 | `delete:` | `tui.rs` 的 `osc8_enabled` / `osc8_enabled_from` 重新读取 `DIPI_OSC8`，与 `TerminalCapabilities.osc8`（`terminal_caps` 已解析同一变量）重复。替换：直接使用 `self.terminal_caps.osc8`。 | `crates/dipi-cli/src/tui.rs` | ~13 |
| 22 | `delete:` | 未生效的 CLI 标志：`--offline`（`CliArgs.offline` 从未被读取，但 help 宣称会禁用网络）、`--approve`（`CliArgs.approve` 从未被读取）、`--tui-mode`（仅吞掉参数值）。替换：无（删除字段、解析分支与 help 行）。 | `crates/dipi-client/src/cli.rs` | ~10 |
| 23 | `delete:` | 小粒未使用 public 函数：`local_ipc::endpoint_path`、`tui_config::load_tui_config`、`tool_summary::is_file_edit_tool`、`debug_log::global_sink`、`events::usage_json`。替换：无。 | `crates/dipi-client/src/{local_ipc.rs,tui_config.rs,presentation/tool_summary.rs}`, `crates/dipi-cli/src/debug_log.rs`, `crates/dipi-core/src/events.rs` | ~15 |
| 24 | `delete:` | 仅为消除 unused import 警告而存在的空函数：`agent.rs` / `session.rs` 的 `#[allow(dead_code)] fn _unused(...)`。替换：无（直接删函数与多余 import）。 | `crates/dipi-core/src/agent.rs`, `session.rs` | ~6 |
| 25 | `delete:` | `cli.rs` 未知长标志分支中的空代码 `if let Some(eq) = arg.find('=') { let _ = eq; }`。替换：无。 | `crates/dipi-client/src/cli.rs` | ~3 |

## 依赖清理清单（14 条）

| crate | 依赖 | 说明 |
|---|---|---|
| dipi-ai | `bytes` | crates 代码与测试中零引用 |
| dipi-ai | `tracing` | 零引用 |
| dipi-cli | `dipi-tools` | 零引用（CLI 只通过 dipi-core/dipi-client 间接使用工具） |
| dipi-cli | `unicode-width` | 零引用（宽度计算在 dipi-client::presentation） |
| dipi-cli | `rustls` | 零引用（TLS 在 dipi-client/dipi-ai） |
| dipi-cli | `tokio-rustls` | 零引用 |
| dipi-cli | `rustls-platform-verifier` | 零引用 |
| dipi-core | `anyhow` | 零引用 |
| dipi-core | `base64` | 零引用 |
| dipi-core | `tracing` | 零引用 |
| dipi-core | `walkdir` | 零引用（walkdir 只在 dipi-tools 使用） |
| dipi-core | `async-trait` | 仅 `extensions.rs` 使用，随发现 #6 一并移除 |
| dipi-mcp | `tracing` | 零引用 |
| dipi-mcp | `tempfile` (dev) | 测试中零引用 |

另外 `[workspace.dependencies]` 中的 `bytes`、`tracing` 在全部 crate 中均无引用，可同时删除。

## 已核对、未列为问题的项（避免误删）

- `serde` 序列化字段（如 `AssistantMessage`、`Usage`、`TruncationResult` 等）即使 Rust 代码中未显式读取，也属于 session JSONL / RPC / details 协议输出，未列入可删字段。
- `SessionBackend::is_remote` 虽只被测试与 tui.rs 一处使用，但生产路径确实有调用，不列入死代码。
- `Tool` trait 本身有 10 个实现，不是单实现抽象；只有其未使用的默认方法 `execution_mode` 列在发现 #12。
- `ToolResult.structured_content` 仍被 events/agent 使用，保留；只列未读取的 `terminate`。
- `dipi-client/src/presentation/*` 中的 `#[cfg(test)]` helper（如 `fit_input_footer_right`、`build_transcript`、`editor_visible_slice`）是测试辅助函数，不属于生产死代码。
- `cargo clippy --workspace --all-targets --offline` 当前零警告，以上所有项均不会由编译器自动提示，删除时需手工核对调用点（本报告已给出路径）。

## 顺带发现（不属于本次过度设计审查范围）

1. `ResourceLoaderOptions.include_project` 被 runtime 赋值，但 `ResourceLoader::reload` 并未读取它（`load_skills` / `load_prompt_templates` 硬编码 `include_defaults = true`）。这更像 `--no-approve` 行为 bug，建议走正常 review/修复流程，而不是只删字段了事。
2. `tui.rs::osc8_enabled()` 不参考 `TerminalCapabilities.osc8`，在 `TERM=dumb` 等场景下会与 `terminal_caps` 判定不一致（见发现 #21，删除重复实现可同时消除该分歧）。

## 建议的处理顺序

1. 先删整块死功能（#1 MCP resources/prompts、#6 extensions、#4 MCP 死配线）——收益最大、边界最清晰。
2. 再删未使用 `pub` API 与未读字段（#2、#3、#5、#10、#11、#12、#23）。
3. 清理配置/CLI 遗留（#7、#8、#22、#24、#25）。
4. 最后做重复实现合并（#13–#21），每项独立提交，便于 `cargo test --workspace` 回归。
5. 依赖清理（#9）放在最后，统一跑一次 `cargo check --workspace --all-targets` 与 `cargo test --workspace`。

## 验证情况说明

- 本报告基于静态阅读 + 脚本引用统计，未实际执行删除，因此所有行数为估算值。
- 删除任一项后应运行：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline`、`cargo test --workspace --offline`。
- 解除 `pub` 引用后若编译报错，说明存在本报告脚本未识别的动态/宏引用，需按报错点回查，不能硬删。
