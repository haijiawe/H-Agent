# 浏览器验收门禁

这是一条**真实浏览器**门禁，不是 jsdom 单测的替代品。它启动真正的 `haijiawe web` 二进制，
再用本机的 Edge/Chrome（headless）通过 CDP 打开会话页，检查只有浏览器才会暴露的契约：

1. `haijiawe_token` 是 `HttpOnly`、`SameSite=Strict`、`Path=/` 的 cookie；
2. 会话 WebSocket 的握手是 `101`，并且回显 `haijiawe.v1` 子协议；
3. 三列外壳、会话头、消息输入框、空转录都挂上了；
4. 从真实输入框发一条消息，模型回合经本地脚本化 provider 返回并在 transcript 里显示；
5. 同一页触发一次工作区外 `fs_write`，审批框出现、批准后工具执行、tool result 回到
   provider，最终回复显示；
6. 1440×900 与 700×900 两个视口下布局正确，窄窗出现抽屉按钮；
7. 可访问性审计：可见按钮都有可访问名称、表单控件都有 label、`id` 不重复、只有一个 `main`；
8. 设置页的环境诊断入口能拉到报告，且空报告不会被画成成功；
9. 设置页的搜索索引能读出总数，并真的执行一次重建（门禁的临时 home 让这件事可丢弃）。

它于 2026-11-28 加入仓库，用来替代过去放在 `D:\tmp-shots` 的一次性 CDP 探针——那些脚本
抓到了 cookie、子协议、`Sec-WebSocket-Accept` 补位三个真实缺陷，但它们不在仓库里，无法复跑。

## 运行

先构建二进制：

```powershell
cargo build -p haijiawe-cli --offline
node tests/browser/check.mjs
```

本机（非 ASCII 检出）通常要带目标目录：

```powershell
$env:CARGO_TARGET_DIR = 'C:\haijiawe-target\haijiawe'
node tests/browser/check.mjs
```

也可以显式指定：

```powershell
node tests/browser/check.mjs --binary C:\haijiawe-target\haijiawe\debug\haijiawe.exe
node tests/browser/check.mjs --browser "C:\Program Files\Google\Chrome\Application\chrome.exe"
```

`check.ps1 -Browser` 现在把 Edge 与 Chrome 当成两台必须到场的浏览器：先跑
`browser-edge`，再跑 `browser-chrome`，两步各自出图、各自计失败。任一可执行文件缺失都会
失败，而不是由默认发现顺序悄悄只跑其中一台。

退出码：`0` 全部断言通过；`1` 断言失败、浏览器/服务起不来或找不到浏览器；`2` 用法错误。
**找不到浏览器是失败，不是跳过**——一条跑不了的检查不能冒充通过。

## 证据

默认把三张 PNG 写到 `target/browser-gate/`，文件名带时间戳：

- `browser-gate-<stamp>-1440.png`：宽屏三列布局、真实回合和 `fs_write` 工具卡；
- `browser-gate-<stamp>-700.png`：窄窗、抽屉按钮、同一回合；
- `browser-gate-<stamp>-320.png`：手机宽度、七个工具、右侧栏标签与子代理窗口。

`--json` 输出机器可读的结果；`--keep` 保留临时 home/workspace/profile 供排查。

## Agent 工具

同一套 CDP 能力已经产品化为内置 `browser_check`（`crates/tool/src/builtin/web/browser.rs`，
helper 是同目录的 `browser_helper.mjs`）。它默认只接受 loopback `http(s)` 或工作区内
`file://` URL，`allowRemote:true` 时才接受普通 `http(s)` 站点；支持 selector/文本核对、
`wait`/`click`/`type`/`press`、工作区内截图和控制台错误；每次调用都是新的无头 profile。
Node 22+ 与 Edge/Chrome/Chromium 缺一不可，所以工具只在两者都在时出现在工具清单里。
`check.ps1 -Browser` 会在上面的界面门禁之后自动跑：

```powershell
cargo run -q -p haijiawe-tool --offline --example browser_check
```

这个示例用一张临时页面证明 Rust 包装、Node helper、`haijiawe_exec::Pipe` 与本机浏览器
能一起工作；它不替代上面的 HAIJIWE 界面门禁，两者关心不同的页面。设置
`HAIJIWE_BROWSER_REMOTE_URL` 时，示例会额外打开一个真实远程页面，验证
`allowRemote:true` 的路径；门禁不设置这个变量，离线机器仍然只跑本地页面。

## 边界

- 只在本机 Windows/amd64 上跑过 headless Edge 与 Chrome；没有 Firefox、Safari、软件光栅化或低端 GPU 矩阵。
- 回合与审批由本文件内的脚本化 OpenAI 兼容 provider 驱动，只证明浏览器到真实服务、日志和工具执行
  的路径；它不评价模型质量。门禁只覆盖一个 `fs_write` 外路径审批，不覆盖所有工具或所有审批分支。
- `browser_check` 与门禁共用同样的 Chromium 边界；默认只接受 loopback/工作区 `file://`，
  `allowRemote:true` 才接受普通 `http(s)`，且最终重定向仍必须是无 userinfo 的 `http(s)`。
  它不是持久浏览器会话，也不提供 DOM dump 或任意 JS 求值。
- 连接 CDP 用的是 Node 22+ 自带的全局 `WebSocket`，不引入 Playwright/Puppeteer；因此没有
  第二套浏览器下载与 npm 依赖。
- React StrictMode 会先挂载一次会话 socket 再拆掉；Chromium 会把这次拆掉记成
  `ERR_CONNECTION_ABORTED` 网络错误。门禁只忽略这一种，并且必须先看到一次成功的 `101`。
