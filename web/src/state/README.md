# 前端状态层

`web/src/state/` 放跨组件、可单测的状态、投影和浏览器本地偏好。React 组件在
`components/`，wire 形状在 `api/`；这里不重复两者。

## 目录

```text
state/
├─ session/       会话运行时：SessionStore、状态词、失败回合的关注/重试、
│                 能力清单、todo_write 计划
├─ transcript/    日志投影：rows、聊天条目/节点/快照、阅读位置、统计条、
│                 每回合改动
├─ composer/      输入管线：编辑器选区桥、附件、草稿状态、slash 命令
├─ workspace/     工作台：WorkbenchStore、能力包目录、dock、打开文件桥、
│                 diff/changed、终端、右栏浏览器
├─ preferences/   用户偏好：主题/字号、过程可见性
├─ presets/       智能体预设：工作台 + 模型的本地组合
├─ app/           应用壳状态：右栏宽度、配额提示、置顶会话
├─ media/         会话图片加载器（attachment id → object URL）
└─ manuscript/    手稿页：章节目录、当前章、草稿与保存
```

## 边界

| 目录 | 拥有 | 不放在这里 |
| --- | --- | --- |
| `session/` | 一次会话的流状态、回合状态、能力与计划 | 组件的渲染状态、全局主题 |
| `transcript/` | `Event[]` → `Row[]`，以及聊天视图要的派生结构 | 事件契约（在 `api/core/events.ts`） |
| `composer/` | 发送前的纯决策：附件上限、slash、草稿 | 输入框 DOM、按钮样式 |
| `workspace/` | 工作台/终端/浏览器/停靠页的 store 与解析 | Monaco 组件、面板 JSX |
| `preferences/` | 主题、字号、过程可见性 | 每会话的 dock 状态 |
| `presets/` | 智能体预设的本地存储与默认项 | 工作台定义、提示词、会话事实 |
| `app/` | 窗口级宽度、配额横幅、置顶 | 会话日志里的事实 |
| `media/` | 图片鉴权与 object URL 生命周期 | 图片组件 |
| `manuscript/` | 手稿目录、当前章、保存 | 手稿页 JSX |

## 规则

1. `state/` 根下不放散文件。新模块先选目录；测试和源文件同目录。
2. `rows.ts` 是唯一的事件→行投影；其他模块从行派生，不另建第二套真相。
3. 派生数据只读日志/行，不把“当前界面看到什么”写回会话事实；浏览器偏好才进 `localStorage`。
4. store 的公开快照要稳定；`useSyncExternalStore` 的读者不应因为每次读取都得到新对象而重渲染。
5. 新增 `localStorage` 键沿用 `h-agent.*` 前缀；读不到或坏数据要回落默认，不抛错。
