# 前端 API 层

`web/src/api/` 是浏览器读写的 wire 边界：HTTP 客户端、事件契约、WebSocket
状态机，以及每个路由的解码器。它不包含 React 组件，也不把服务端没发的字段
补成默认值。

## 目录

```text
api/
├─ core/           client（fetch/auth/错误信封）、protocol、events、types、
│                  index（搜索索引）、stream（流状态机）、transport（WebSocket）
├─ control/        capabilities、capabilityAdmin、control、doctor、health、
│                  inbox、maintenance、usage
├─ collaboration/  subagents、teams
├─ workspace/      workbench（文件/diff/保存）、workbenches（能力包目录）、pick、desktop（投屏状态）
├─ delivery/       delivery（verify/pr 报告）、goal、presents、schedules
└─ providers/      providers（模型线路）、models（日志里见过的模型）
```

## 边界

| 目录 | 拥有 | 不放在这里 |
| --- | --- | --- |
| `core/` | 客户端、协议/事件形状、流与传输、类型唯一入口 | 某个面板专用的路由 |
| `control/` | 会话控制、能力/技能/MCP、doctor、inbox、维护、用量 | 团队板与子代理 |
| `collaboration/` | 子代理树、团队板/worker 日志 | 团队面板 JSX |
| `workspace/` | 文件树、文件读写、diff、能力包 | 工作台 store（在 `state/workspace/`） |
| `delivery/` | verify/pr 报告、goal、交付清单、定时任务 | 交付面板 JSX |
| `providers/` | Provider 线路与模型目录 | 设置页 JSX |

## 规则

1. `api/` 根下不放散文件。新路由先选目录；测试和源文件同目录。
2. wire 形状以 `core/protocol.ts` 和 `crates/protocol/src/protocol/mod.rs` 为准，两者同一次提交改；组件只能从 `core/types.ts` 拿协议类型。
3. 解码器必须防御：缺字段、旧服务端 404、未知枚举都降级成“未报告/空列表”，不抛错、不编造。
4. `202 accepted` 只表示请求被接受，不表示回合成功；成功与否从事件日志/board 读。
5. `core/client.ts` 是唯一的 fetch/token/错误信封入口；别的模块不要再包一层 fetch。
