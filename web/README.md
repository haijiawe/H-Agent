# h-agent web 界面

一个 `H-Agent` 会话的浏览器界面：会话列表、虚拟化转录、工具卡片、审批弹窗和输入框。
它通过 HTTP 加上每会话一个 WebSocket 跟 `h-agent web` 说话。没有 UI 套件、没有 CSS
框架；转录本体的虚拟滚动与流式 reducer 就在这个目录里，回合导航复用了
`@tanstack/react-virtual`（`src/vendor/chat/chat/TurnNavigator.tsx`）。

## 跑起来

界面在编译期从 `web/dist` 内嵌进 `h-agent` 二进制，并从 `/` 提供。开发时把 API 与
Vite 并行跑：

```powershell
# 终端 1 —— 127.0.0.1:8848 上的 API（token 打在 stderr）
.\bin\h.exe web --addr 127.0.0.1:8848

# 终端 2 —— 127.0.0.1:5173 上的界面，把 /api 与 /ws 代理到 :8848
cd web
npm run dev
```

带着会话 token 打开一次开发地址：

```
http://127.0.0.1:5173/?token=<token>
```

`?token=` 只被读**一次**，存进 `sessionStorage`（**绝不**用 `localStorage`），
然后用 `history.replaceState` 从地址栏删掉——URL 里的 token 会留在截图、shell 历史
和浏览器历史里。刷新时复用已存的 token。路由是 hash 路由（`#/s/<id>`），所以服务器
不需要任何 SPA 兜底规则。

想把开发代理指向别的服务器，设 `$env:H_DEV_API="http://127.0.0.1:9000"`。

## 构建、测试、检查

工具链是 Node 26.15.1 LTS（根 `.nvmrc` 与 CI 同版本；`web/package.json` 的 `engines`
最低要求 `^22.22.2 || ^24.15.0 || >=26.0.0`）。npm 是唯一包管理器，`package-lock.json` 是唯一提交的锁文件；
本地运行 pnpm 产生的 `pnpm-lock.yaml` 已在 `.gitignore` 中忽略。

```powershell
cd web
npm ci            # 精确锁定的版本，lockfile 进仓库
npm run typecheck # tsc --noEmit (the wrapper moves the native compiler off a non-ASCII path when needed)
npx vitest run    # 测试
npm run build     # -> web/dist/index.html + web/dist/assets/*
node scripts/bundle-budget.cjs   # 包体预算：JS 首屏/总量 + CSS 总量
```

npm 的缓存必须放在仓库外或按本机环境配置（例如 `npm_config_cache` 指向一个有写权限的目录）；不要依赖用户目录默认缓存被其他工具沙箱挡住。上面两条命令只依赖当前仓库，不再引用固定盘符。

`scripts/bundle-budget.cjs` 量 JavaScript 与 CSS 两组载荷。JavaScript 有两种：**首屏**
那份——`index.html` 加它的静态 import，也就是读者要等的东西——上限是 600 KiB gzip，
这是界面设计承诺的数字。Monaco 走动态 `import()`，没打开文件前不会取它；它的
chunk 和语法文件单独算作**懒加载**那一组。CSS 从 2026-12-22 起纳入同一道门禁：总量
上限 960,000 raw / 200 KiB gzip，首屏 `<link rel="stylesheet">` 与懒加载分块分别打印，
新增样式不能只藏在总量里。所有上限都写在脚本里，抬高任何一个是可见的编辑，而不是悄悄漂移。

JavaScript 的三条上限里只有 600 KiB gzip 是承诺，其余两条是派生/观测门槛，脚本头部逐条
写明了来历；CSS 的两条是观测门槛。**600 KiB gzip 是承诺，也是浏览器实际收到的传输量**：
`crates/server/src/http/server/static_assets.rs` 对 `/assets/*` 与 `index.html` 做 gzip
协商，客户端接受时发 `Content-Encoding: gzip` 并带 `Vary: Accept-Encoding`；不接受时
退回未压缩。raw 是内嵌/磁盘体积，仍要看，因为它能在压缩把增长藏起来之前抓住膨胀。
**`eagerRaw` 是从承诺反推出来的派生上限**：2026-12-06 按 `614400 / 0.3062 = 2006851`
重算；旧的 `700000` 是 2026-11-24 写下的一条观测，已经不再使用。抬高其中任何一个值都是
改承诺或改门槛，不是修门禁。

当前（2026-12-22 本机实测，`npm run budget`）：

| | JS eager | JS total | CSS eager | CSS total |
| --- | ---: | ---: | ---: | ---: |
| raw | 1071413 | 5427718 | 242819 | 887906 |
| gzip | 324596 | 1439264 | 45157 | 181267 |
| 上限 | 2006851 raw / 614400 gzip | 1638400 gzip | 无单独上限 | 960000 raw / 204800 gzip |
| 余量 | 935438 raw / 289804 gzip | 199136 gzip | — | 72094 raw / 23533 gzip |

首屏 JS gzip 用掉承诺的 52.8%，总量 JS gzip 用掉懒加载上限的 87.9%，CSS gzip 用掉
CSS 上限的 88.5%。`eagerRaw` 的余量看起来大，是因为它按同一压缩比把 600 KiB 的承诺
折算成 raw；它不是另一条更宽松的承诺。Monaco 侧 2026-12-22 从 `edcore.main` 收窄为
`editor.api` 加实际使用的编辑贡献（查找、折叠、多光标、行操作、括号匹配等），不再打包
inline completion、hover、suggest 与语言服务；升级 Monaco 后先跑这里与浏览器门禁。

`npm run build` 写出 `web/dist`，`h-agent-cli` 在编译期用 `include_dir!` 把它内嵌——
跑起来的二进制不读这个目录，所以重建了 bundle 就得重建二进制
（`cargo build --release -p h-agent-cli`，再把产物复制成 `bin/h-agent.exe`）。
source map 保持关闭（它们会把源码也打进二进制）。

## 每样东西在哪

| 路径 | 负责什么 |
| --- | --- |
| `src/api/` | 按功能域分：`core/`（client/protocol/events/stream）、`control/`、`collaboration/`、`workspace/`、`delivery/`、`providers/`；边界和文件树见 `src/api/README.md` |
| `src/api/core/protocol.ts` | wire 形状，镜像 `crates/protocol/src/protocol/mod.rs`——两者必须在同一次提交里改（当初生成这个文件的 Go 生成器没有随重写搬过来） |
| `src/api/core/types.ts` | 协议类型唯一的导入口（让测试不依赖生成器） |
| `src/api/core/events.ts` | 来自 `docs/contracts/events-v1.md` 的事件信封与 payload 形状，带未知类型的兜底 |
| `src/api/core/client.ts` | 带类型的 fetch 包装（Bearer + `X-H-Protocol`）、token 捕获、POST 上的 `Idempotency-Key` |
| `src/api/core/stream.ts` | 流式 reducer：snapshot → event → delta，按 seq 去重，检测空洞 |
| `src/api/core/transport.ts` | WebSocket 本身：带退避的重连、`?after=<lastSeq>`、心跳 |
| `src/state/transcript/rows.ts` | 事件 → 转录行（工具调用/结果与审批请求/裁决各自合并） |
| `src/state/session/sessionStore.ts` | 给 `useSyncExternalStore` 用的每会话 store，每个动画帧只渲染一次 |
| `src/state/session/capabilities.ts` | 从最后一次请求的工具名 → 能力面板的分节 |
| `src/state/workspace/workbench.ts` | 工作台 store：打开的标签、草稿、每个标签读到时的摘要、保存与冲突状态 |
| `src/state/` | 按功能域分：`session/`、`transcript/`、`composer/`、`workspace/`、`preferences/`、`app/`、`media/`、`manuscript/`；边界和文件树见 `src/state/README.md` |
| `src/api/workspace/workbench.ts` | `files`/`file`/`diff`/`PUT file`——列目录、读、存，以及那些「宁可拒绝也不渲染」的解析器 |
| `src/components/transcript/virtual/` | 转录专用虚拟滚动：Fenwick 偏移索引、按行键测量的高度、锚点恢复 |
| `src/components/` | 按功能域分：`session/`（壳与输入）、`transcript/`（消息流）、`goals/`、`collaboration/`、`delivery/`、`ui/`、`command/`、`settings/`、`frame/`、`nav/`、`dock/`、`ide/`、`manuscript/`；职责和文件树见 `src/components/README.md` |
| `src/components/ide/` | 三栏工作台：`Workbench`、`FileTree`、`Tabs`、`EditorPane`（Monaco，懒加载）、`DiffList` |
| `src/morrow/` | `#/morrow` 派生预览壳：`shell/`（入口与三栏）、`shared/`（类型/字体/adapter）、`conversation/`、`workspace/`、`work/`、`memory/`、`delivery/`；职责和文件树见 `src/morrow/README.md` |
| `src/styles/` | 生产样式分片：`base/`（tokens/typography/studio）、`shell/`、`chat/`、`panels/`；全局入口仍是 `src/styles.css`，边界见 `src/styles/README.md` |
| `src/markdown/parse.ts` | 块级 markdown 解析器（没有语法高亮） |

## 这个界面必须守的渲染规矩

出自退役树里 `02-architecture.md` §10.1 的设计；这些规矩在这里由测试守着，
[../docs/ops/web-ui.md](../docs/ops/web-ui.md) 记录了让它们对得起账的实测数字。

1. **DOM 里只有可见窗口 ±1 屏**，不管转录多长。行高在提交后测量、按行键缓存；
   滚动位置做锚定，所以往前面塞旧行不会跳。
2. **流式过程中每个动画帧最多渲染一次。** 流帧同步打进 reducer（顺序等不了），
   但 React 的快照从 `requestAnimationFrame` 发布；一串 delta 帧只花一次渲染。
3. **markdown 按块解析、按块记忆。** 正在增长的助手行只重解析它最后一块，
   不是整篇转录。
4. **delta 只是提示。** `assistant/message` 才是权威文本（`docs/contracts/api.md`
   §4.8）；一个 seq 最终没变成 message 事件的 delta 会被丢弃，而不是显示成幽灵。
5. **工具输出是有界的。** 服务器封顶 64 KiB 并用 `truncated: true` 说明；
   卡片显示这个标记、折叠成前 20 行和后 20 行，工具失败时显示机器错误码。
6. **导出签名里不许有 `any`，token 不许进 `localStorage`。**

## seq 出现空洞是服务器的缺陷，不是界面的状态

这条流绝不能把同一个事件应用两次，也绝不能跳过任何一个。reducer 记着 `lastSeq`，
丢掉任何 `<= lastSeq` 的（重连重放），并把超出 `lastSeq + 1` 的 `seq` 当作协议违规：
停止信任这个 socket，从最后应用过的 seq 重新取 `GET /events` 直到追上。状态栏之所以
显示 `lastSeq`，就是为了让这件事可被观察。

## 本版边界

- 目标与定时任务是这一版新增的两条写路径。目标只往会话日志追加 `goal/created` /
  `goal/ended`，不会自动开一轮；定时任务只改 `<dataDir>/schedule/tasks.json`，
  触发仍由 `h-agent schedule run` 负责，界面不提供「立即运行」。
- 交付物预览是只读的：Markdown、JSON、CSV/TSV、HTML（空沙箱，脚本不运行）与纯文本
  可以就地读；二进制、被截断的文件、以及远端工作区里的交付物仍交给右栏工作台。
- 审批卡解释的是一条调用，不是一份权限。批准只对这一次生效，界面不提供会话中途
  放宽沙箱的开关；`escalate: true` 只说明服务端在请求越界，不是「已授权」。
- Provider/模型账号、Skill/MCP 安装启停、PR/CI/review、每会话 worktree、文件级
  rewind、Team 派工与消息队列都没有浏览器写路由；界面不画一个点了会撒谎的按钮。
  命令面只调用真实存在的 `GET /api/search` 与会话路由。