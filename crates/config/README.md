---
dir: crates/config
layer: L0
role: config file, home directory, defaults, and MCP entry validation warnings
public: [Config, SandboxAccessConfig, MCPServerConfig, MCPOAuthConfig, MCPConfig, MCPConfigError, SkillsConfig, SubagentConfig, SubagentProviderConfig, PluginsConfig, ExpertsConfig, TeamConfig, mcp_preset, MCP_PRESETS, McpPreset, McpPresetAccess, load, home_dir, default_path, plugin_root, expert_roots, subscription, SANDBOX_READ_ONLY, SANDBOX_WORKSPACE_WRITE, SANDBOX_FULL_ACCESS]
may_import: [h-agent-core]
must_not: [h-agent-exec, h-agent-sandbox, h-agent-session, h-agent-llm, h-agent-tool, h-agent-protocol, h-agent-server, h-agent-cli]
gate: make arch
---

# h-agent-config

## 做什么

`h-agent-config` 负责 `~/.h-agent/config.json`（或 `H_AGENT_HOME` 指向的目录）的读取、默认值与校验。
配置里的未知成员被忽略，这样更新的配置可以交给旧版本加载；缺失文件不是错误，直接返回默认值。
MCP 条目的错误不会让整份配置加载失败：坏条目被跳过并记录到 `warnings()`，其余服务器照常可用。
这个选择是刻意的——一个服务器的拼写错误不能阻止整个运行时启动。

## 目录

| 目录 | 放什么 |
| --- | --- |
| `subscription/` | 内置订阅线路目录（`subscription/mod.rs`） |

## 公开面

- `Config`：`defaults()`, `load(&Path)`, `validate()`, `ensure_data_dir()`, `warnings()`,
  `mcp_warnings()`, `usable_mcp_servers()`, `skill_roots()`, `sandbox_allow_net()`；`skill_roots()` 在配置的技能根之后、仅当 `<dataDir>/market/bundles` 存在时追加它，所以 `h-agent market install` 装的 skill bundle 会被 `skill` 工具看到；字段
  `profile`, `model`, `provider`, `ca_file`, `data_dir`, `sandbox`, `sandbox_access`, `debug`, `mcp`, `skills`,
  `subagent`, `verify`, `fallback`。
- `MCPServerConfig` / `MCPOAuthConfig` / `MCPConfig` / `SkillsConfig` / `SubagentConfig` / `TeamConfig`：与 Go 配置相同的
  JSON 形状（`servers`, `roots`, `maxDepth`, `timeoutMs` 等）。产品默认值：`subagent.maxDepth=2`、
  `subagent.maxActive=1`、`team.maxParallel=4`，因此新安装无需改配置就能委派子代理与跑团队；显式写 0 分别关闭
  `subagent` 工具、退回子代理包默认（一次一个）和关闭 `team` 工具。三个字段都始终参与序列化，显式 0 不会在保存后
  被读成默认值。`MCPOAuthConfig` 的
  `oauth` 为空对象时表示让 CLI 做发现；它只放端点、client 和 scope，token 不在配置里。
  MCP 条目支持 `allowedTools`/`deniedTools` 暴露白黑名单与 `readTools` 只读分类：
  `readTools` 中且被暴露的工具在运行时免审批，其余工具（写入和未分类）仍逐次审批；
  `readTools` 不允许与 `deniedTools` 重叠，位于 `allowedTools` 之外只是被隐藏。
  `mcp_presets` 模块提供 `MCP_PRESETS` / `mcp_preset(id)` / `McpPreset::entry`，内置
  Google Workspace 的 Gmail、Calendar、People API 三个 MCP 预置与读写工具清单，以及
  Microsoft 365 Work IQ 单端点预置 `m365-workiq`（`productivity` 类别，8 个只读 + 4 个写入工具）。
- `SandboxAccessConfig`：`sandboxAccess` 对象，成员 `read`、`write`、`network`、
  `memoryMaxMb`、`pidsMax`、`cpuMax`、`netAllowlist`。
  `read`/`write` 是对沙箱默认授权的整体替换（显式空列表表示“什么都不额外授权”）；
  `network` 是布尔值，决定沙箱子进程能不能用网络，缺省即 `false`。
  `memoryMaxMb`/`pidsMax` 是 Linux cgroup v2 的字节与进程数上限；`cpuMax` 原样
  写入 `cpu.max`（`"max"` 或空表示不限）；`netAllowlist` 是精确主机名或
  `*.suffix` 的通配主机清单，只允许在 `network: true` 时使用，否则
  `validate()` 直接拒绝，避免一份自相矛盾的配置拖到第一条命令才失败。Linux 的
  bwrap 路径用它做严格网络隔离：子进程在空网络命名空间里，只能经宿主机
  Unix socket 和命名空间内 relay 访问代理；Landlock 回退才退化为 TCP 回环代理。
  所有成员都是 `Option`，因为“没写”和“写了 false/空列表/0”必须可区分：
  前者落到默认值，后者是操作者的明确决定——尤其 `0` 是显式的“不设上限”，
  不是“没有配置”。`sandbox_allow_net()` 是读 `network` 的唯一入口——它把“缺省”
  和“显式 false”收敛成同一个有效答案 `false`。
- `CacheConfig` / `CacheProviderConfig` / `PruneConfig`：`cache` 段。前者是
  `providers`（按 host 覆盖内置缓存表）加 `prune`（请求级工具结果修剪，默认关）。
  这里只做**解析与校验**：`mode`/`scope` 只接受文档里的拼写，同一 host 不许声明两次，
  `maxOutputBytes` 为 0 且启用即报错。把段落翻成 `h_agent_llm::CachePolicy` 是
  `h-agent-cli` 的 `cachewire`——本 crate 是 L0，不能 import LLM crate。
- `VerifyConfig`：`verify` 段。`afterEdit` 默认 `false`；开启后 `h-agent-cli` 在
  `fs_write`/`fs_edit`/`fs_apply_patch` 成功后自动调用 `verify`。`only` 默认 `test`，
  接受空（all）、`all`、`test`、`lint`、`build`；其他拼写在 `validate()` 报错。
- `SearchConfig`：`provider`（空/`json`/`duckduckgo`/`bing`）、`endpoint`、`key`，以及可选的 `fallbacks` 数组（最多 4 个 `{provider, endpoint, key}`，供 `research` 多源并行检索；每项单独校验 provider 与 JSON endpoint，错误信息带 `search.fallbacks[N]` 下标）。
  `duckduckgo` 与 `bing` 是免 key 的内置 HTML 页面；它们不会因为没有 endpoint 而消失。
  空 provider + 空 endpoint 仍然表示“没有 `web_search`”，默认不会把查询发出去。
- `subscription`：内置订阅线路目录。每条线路固定 `id`、wire 协议、默认 base URL 和认证
  方式；`OAuthConfig::resolved()` 与 `h-agent auth login` 都读这一张表。API-key 线路不需要
  OAuth 注册，`h-agent auth login` 只把 `H_AGENT_API_KEY` 存进 token 文件。
  `glm-coding-plan` 与 `workbuddy` 是没有 RFC 6749 端点的浏览器流，`oauth.rs` 为它们各留
  一条分支；`minimax-code` 仍是标准设备码，只是设备请求多带 PKCE。
- `home_dir()` 与 `default_path()`：先看 `H_AGENT_HOME`，否则用户主目录下的 `.h-agent`。
- 沙箱模式常量 `SANDBOX_READ_ONLY`、`SANDBOX_WORKSPACE_WRITE`、`SANDBOX_FULL_ACCESS`。

## 依赖与边界

只依赖 `h-agent-core` 与标准库（外加 serde/serde_json），不得导入任何更高层的 crate。
配置层不知道沙箱如何安装、会话如何写日志，也不执行任何命令；`ensure_data_dir()` 只创建数据目录
并写入再删除一个探针文件，不修改配置本身。

## 不要做

- 不要把未知的 JSON 成员当作错误；旧版本必须能读新配置。
- 不要让一个坏 MCP 条目阻止整份配置加载。
- 不要在库代码里对 I/O 或解析结果使用 `unwrap()`/`expect()`。
- 不要把 `dataDir` 为空当作合法配置（回落到默认目录）。
- 不要把 `sandboxAccess.network` 写成裸 `bool` + `#[serde(default)]`：那样“没写”和
  “写了 false”会合并成同一个值，以后想改默认值就没有据可依了。
