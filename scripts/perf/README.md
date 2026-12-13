# scripts/perf

一个只依赖 Node 标准库的采集工具。它回答三个问题：

1. 一次模型调用里，首 token 和后续生成各占多久？
2. 一次 agent 轮次里，模型、工具和循环其它开销各占多久？
3. 参考实现 DSH 的历史会话里，同样的三段各占多少？

它不是运行时依赖：Rust 二进制不 import 这个目录，也没有因此新增 crate 或 npm
依赖。它是开发期工具，用来把“感觉慢”变成可复现的数字。

## 命令

```powershell
# 只看模型：必须 --yes，因为会花真实 token
node scripts/perf/collect.mjs model --yes --samples 3 --max-tokens 96

# 折我们自己的会话日志
node scripts/perf/collect.mjs agent --agent-sessions "$env:USERPROFILE\.agent-evolution\sessions"

# 量一次真正的无工具前缀（应看到 prefix 0t）
& 'E:\path\to\agent-evolution.exe' chat --no-tools --session perf-no-tools `
  'Reply with exactly: COMPARE-OK'
node scripts/perf/collect.mjs agent --limit 1

# 折 DSH 的历史日志，并量 DSH CLI 启动
node scripts/perf/collect.mjs dsh --dsh-sessions "$env:USERPROFILE\.dsh\sessions" `
  --dsh-bin "D:\dsh\resources\runtime\cli\bin\dsh.cmd"

# 启动开销
node scripts/perf/collect.mjs startup --agent-bin "E:\path\to\agent-evolution.exe" `
  --dsh-bin "D:\dsh\resources\runtime\cli\bin\dsh.cmd"

# 全部；模型只在 --yes 时跑
node scripts/perf/collect.mjs all --yes --out E:\agent-evolution-target\perf
```

`--out` 写 `perf.json` 与 `perf.md`，不指定就只打印 Markdown（`--json` 打印 JSON）。

## 指标口径

- `TTFT`：请求发出到第一个非空 delta（正文或 reasoning）的时间。它回答“连接和排队等了
  多久”，不回答“模型写得多快”。
- `decode`：首 token 到流结束；`tok/s` = 输出 token / decode 秒。长 total 配短 TTFT
  是生成慢，不是网络慢。
- `modelMs`：会话日志里 `assistant/message.payload.durationMs` 的和，覆盖整次模型调用。
- `firstTokenMs`：同一条 `assistant/message` 里记录的首个可见 delta 时间；它通常占
  `modelMs` 的绝大部分，因此报告会单独列出 `TTFT p50` 与平均 TTFT。
- `systemBytes` / `tools`：`request/context` 记录的系统提示字节数和请求里的工具数；
  报告里的 `prefix` 列把两者写成 `系统字节/工具数`，用来比较裁剪前后的前缀。
- `toolMs`：`tool/result.payload.meta.durationMs` 的和。
- `otherMs`：wall 减去上面两项，包含循环、检查、落盘和测试自身的准备。
- DSH 的 `modelMs` 用 `assistant/message.time - step/start.time` 折叠；`tokens` 列取
  `assistant/message.usage` 的 `inputTokens/outputTokens`。
- DSH 会把一些 `tool/result` 成批晚写，调用时间与结果时间可能相差几小时；这类差值标成
  `tool timing suspect`，不计入工具时间，避免把日志刷盘时间当成工具执行时间。

## 同模型对照

历史 DSH 轨迹来自不同 provider/model，不能当同条件比赛。要拿同模型单轮，需要给 DSH
一份临时 provider patch，把 `llm-pi-ai` 指向本地网关；patch 只经 `--patch` 传入，
不改安装目录，也不把 key 写进文件：

```yaml
- id: llm-pi-ai
  config:
    providers:
      magpie:
        displayName: Magpie
        apiKeyEnv: MAGPIE_API_KEY
        api: openai-completions
        baseURL: http://127.0.0.1:3425/v1
        models:
          - id: auto/hy4flash-free
            contextWindow: 262144
- id: agent-default-model
  config:
    provider: magpie
    model: auto/hy4flash-free
```

```powershell
$env:MAGPIE_API_KEY = 'magpie'
& 'D:\dsh\resources\runtime\cli\bin\dsh.cmd' --profile headless `
  --patch E:\agent-evolution-target\dsh-magpie.patch.yml `
  'Reply with exactly: COMPARE-OK'
```

对照时固定提示词与模型，记录进程 wall、会话日志的 `modelMs`、输入/输出 token；一次样本
不够，至少跑三轮。网关 TTFT 会抖动，数字只能说明形状，不能当精确 A/B。

## 边界

- 模型探针复用 `~/.agent-evolution/config.json` 的 `baseUrl`、`model` 和
  `modelDefaults[].reasoningEffort`；不读也不打印密钥。需要网关在跑。
- DSH 历史日志是 zstd 多帧追加。Node 的 `zstdDecompressSync` 只解第一帧，所以这里先
  按 magic 切帧再逐帧解；不切帧只会看到一条 session 头。
- DSH 轨迹来自不同 provider/model，不是同条件比赛。它只能说明“参考实现的形状”，
  不能证明“我们的模型比 DSH 快”。
- 单测：`node --test scripts/perf/lib.test.mjs`。
