# 交接 —— 现在站在哪，什么东西会咬你

这是你接手这棵树第一天上手要读的文档。它是记录，不是决策：它描述交接提交时的状态、刻意没造的东西，以及那些已经吃掉某人几个小时的坑，免得它们再吃你同样的几个小时。

这里的每一条都在本机上测过。凡是在本机测不了的主张，它就写明测不了，而不是猜。

**读法：** 这是交接那一刻的切片，数字与「没接 / 未做」都会过期；本文各节按时间追加，后面的结论盖住前面的。当前状态看 [README.md](README.md) 的索引与各 ADR，不要拿这份当现状。

> **当前状态（2026-12-07 审计）：** 审计时 HEAD `5a7ac14`（只改文档），26 个 crate；HEAD 以 `git log -1` 为准。最近一次全量 CI 是 run `47667758108` 在 head `a2b6f09` 上全绿（Windows、Ubuntu、lint、browser gate 全过；文档与网页作业按分类跳过）。下面的 `f4ccae4`、24/25 个 crate、旧二进制与旧门禁数字都是交接快照，不是现状；当前索引用 [README.md](README.md)，当前验证用 [manual/verification.md](manual/verification.md)。

## 这是什么

`agent-evolution` 是一个本地优先的编码 agent harness：一个 Rust 二进制，在一条只追加的事件日志上驱动模型，外加由同一个二进制提供的本地 Web UI。关于一个会话的每一个事实都是 `<dataDir>/sessions/<id>.jsonl` 里的一行，按顺序，永不重写——见 [../AGENTS.md](../AGENTS.md) 里的三条法则。

交接时二十四个 crate（当前二十六个，见顶部横幅）分四层，由 [../architecture.yaml](../architecture.yaml) 与 [../tools/archcheck](../tools/archcheck) 强制。冻结的接口面是 [contracts/](contracts/README.md)；[../tests](../tests) 下的语料则是证明各读取器守得住它们的东西。

## 交接提交时的状态

| | |
| --- | --- |
| HEAD | `f4ccae4`，与 `origin/master` 一致，工作区干净（这张表是那次交接的快照；此后的变化见下面各节） |
| 提交数 | `master` 上 88 个（这棵树丢过一次历史又找回来一次——见坑） |
| crate 数 | 25 个（交接快照，含 `workbench`；正文另一处写 24，都是历史；当前 26，见顶部横幅），外加 `tools/archcheck` 与 `tools/bench` |
| Rust | 279 个被跟踪的 `.rs`，含测试约 109k 行 |
| 测试 | 整个 workspace 1633 通过、0 失败、118 套（`cargo test --workspace --offline`） |
| 二进制 | `bin/agent-evolution.exe`，14,598,656 B，SHA-256 `267E322A329C3A047B7835C800133A2390EC5A84119DCD0354FEB007E1576F73`，`agent-evolution 0.0.0-dev (unknown) windows/amd64 rustc 1.96.0` |
| 门禁 | `check.ps1` → `check: ok`（fmt、clippy `-D warnings`、archcheck、workspace 测试） |
| CI | 六个 job；这个提交上的最近一次运行全绿（ubuntu、windows、lint、what-changed；web 与 macos 按设计跳过） |
| 许可证 | PolyForm Noncommercial 1.0.0（`LICENSE`、`Cargo.toml`），明确禁止商业使用；第三方 MIT 组件保留原许可证 |

`bin/agent-evolution.exe` **不在 git 里**：`.gitignore` 忽略 `/bin/*`（只留 `bin/README.md`）与 `*.exe`，所以一份新克隆根本没有这个文件，得按下面"重建二进制"自己造一份。它也不是 cargo 产物——它内嵌了构建好的 web bundle，跳过 `vite build` 得到的是上一版 UI。

## 东西都在哪

```
D:\agent-evolution            这棵树（git repo，remote 为 haijiawe/agent-evolution）
D:\reference         只读资料：DSH rc.5 源码、品牌素材、工具
D:\_agent-scratch    更早会话归档的日志（可以安全删掉）
```

`D:\reference\deepseek-harness-master` 是 DSH 0.2.2-rc.5 的源码。它是 [dsh-vs-agent-evolution.md](dsh-vs-agent-evolution.md) 与 [agent-comparison.md](agent-comparison.md) 的参照；本树里没有任何东西 import 它。

## 构建与验证

```powershell
cargo test --workspace --offline
cargo run -q -p archcheck --
pwsh -NoProfile -File .\check.ps1      # 全部门禁，按 CI 顺序；热态约 40 s
```

两个事实，都实测过，都不可协商：

- **只能用 MSVC，且离线。** GNU 工具链装着但是坏的（`dlltool.exe: program not found`），crates.io 不可达；`--offline` 读的是 rsproxy 镜像。
- **构建路径必须是 ASCII。** `D:\agent-evolution` 没问题，什么都不用设。如果你把树挪到路径里带非 ASCII 字符的地方，先把 `CARGO_TARGET_DIR` 指到 ASCII 目录，否则每个要编译 C 的 crate 都会以 `cl: D8050` 失败。

### 重建二进制

```powershell
cd web; npx vite build; cd ..
cargo build --release -p agent-evolution-cli
Copy-Item .\target\release\agent-evolution.exe .\bin\agent-evolution.exe -Force
```

第一步不是可选的：`agent-evolution-cli` 内嵌 `web/dist`，所以没有它构建出来的二进制提供的是上一版 UI。`npx tsc --noEmit` 与 `npx vitest run` 住在 `web/` 里，必须在其中运行——从仓库根跑，`npx` 会找到错的 `tsc`。

## 发布

`git push` 与 `git fetch` 在这个网络上打 github.com:443 都会死（连接重置）。`origin/master` 改为通过 REST API 维护：

```powershell
node scripts/sync.cjs "commit message"   # 提交、推送、对齐
node scripts/sync.cjs --no-commit        # 推送并对齐当前 HEAD
node scripts/sync.cjs --dry "message"    # 只说会做什么，不写任何东西
```

第三步是大家会忘的那一步。通过 API 创建的提交是一个新对象，所以即使树逐字节相同，它的 SHA 也和本地不同；`sync.cjs` 在本地重建那个对象（API 会把时间戳归一到 `Z` 并丢掉消息末尾的换行，所以它两个维度都试），并且**拒绝移动分支**，除非重建对象哈希到 GitHub 报出的那个 SHA。它从 `$GITHUB_PAT`，或 `$AGENT_EVOLUTION_CREDENTIALS`（默认 `D:\dsh\.credentials.yaml`）里的 `GITHUB_PAT:` 读 token，且从不打印它。

如果你哪天把 `git push` 弄通了，删掉 `scripts/sync.cjs`，回到裸 git——这个脚本只是为了绕开一台机器的网络。

## 造了什么

下面每一波都已收尾，并且在本目录里有自己的记录。"收尾"指的是记录里的验收标准跑过，而不是功能已经穷尽。

| 波次 | 加了什么 | 记录 |
| --- | --- | --- |
| M0–M7 | 移植本身：信封、日志、投影、工具、沙箱、服务端、CLI、发布流水线 | [08-rust-port.md](08-rust-port.md) |
| P1–P4 | `agent-evolution-net`、`web_fetch`/`web_search`/`worktree`/`present`/`read_image`、把附件移出日志、capabilities 端点、插件、市场、专家名册、团队 | [09-platform-tier.md](09-platform-tier.md) |
| W1–W6 | 结构化子代理输出、goal 修订/CAS、压缩 `surfaceOp` + 剪枝器、两个重写缝、团队任务图 | [10-agent-parity.md](10-agent-parity.md) |
| A–E | header 级委派深度、每步 goal 栅栏、压缩事务、`request-error` 缝、跨进程 `interrupt` | [10-agent-parity.md](10-agent-parity.md) |
| S1–S5 | 子代理标识（`catalog`/`descriptor`）、有界池、冷恢复、settled 通知、进程外 worker 后端 | [12-subagent-port.md](12-subagent-port.md) |
| G1–G8 | attempt 记账、通用监听面、常驻阶段机、持久 inbox 队列、steer、异步 settlement、具名后端、团队板投影 | [agent-gaps.md](agent-gaps.md) |
| H1–H7 | `request/context`、`cancelledBy` 原因、goal 的 `domain`/`fold`/`runtime` 拆分、队列排空、会话归档、不可变性证据、每个 Web 会话一个常驻 agent | [agent-gaps.md](agent-gaps.md) |
| I1–I3 | 字节游标之后的增量投影、增量转录扫描、workspace 读取 API（`files`/`file`/`diff`） | 本文件 §"IDE 转向" |
| D1 | Tauri 2 桌面壳，以及它打开的三栏工作台 | [apps/desktop/README.md](../apps/desktop/README.md) |

### IDE 转向

交接之后工作转向了工作台而不是聊天页，这改了几件事，而 harness 本身没动：

- **一个 turn 不再重读整条日志。** `Agent::snapshot` 以前每个 turn 都调 `read_all` 把每个事件重新投影一遍——在本机上实测 88,916 events/sec，所以 100,000 个事件在向模型问任何话*之前*就要花 1.8 s，500,000 个要花 9 s。`Store::read_after` 加上一个压在字节游标后面的 `Projection`，让一个 turn 的代价等于这个 turn 新增的部分；末尾被截断的半行会留给下一次调用，而不是被消费掉。
- **转录是增量扫描的。** `compressedBlocks` 以前每个动画帧都走一遍所有事件；`collectBlocks`/`blocksFromScan` 保留一个扫描位置，而 `toBeyondHead` 的结论是重算而不是缓存，因为它随着 head 增长会翻转。
- **窗口能读 workspace**，走 `GET /api/sessions/{id}/files`、`/file` 与 `/diff`——它们从 `session/start` 解析出 workspace，拒绝 `..` 与符号链接逃逸，文本上限 1 MiB，且从不写入。
- **窗口也能把它写回去**，走 `PUT /api/sessions/{id}/file`，前面挡着一个乐观的 `expectedSha256` 校验和一个 Monaco 编辑器。一次保存追加一条 `file/write` 事件——刻意不是 `tool/call`，因为没有任何模型参与，而一份说反了的转录是没法读的；被拒的保存（会话只读、路径逃逸、摘要过期）则什么都不追加。Monaco 是打包进来的，不是从 CDN 拉的：桌面壳没有网络。
- **改动也能被扔掉**，走 `POST /api/sessions/{id}/revert`，落一条 `file/revert` 事件（第三类动作，理由同 `file/write`）。请求只带路径：提交过的字节是服务端去读的，所以客户端的摘要过期不了，还原也能重复执行。git 从没提交过的文件返回 `409` 而不是被删掉——「已提交版本」不存在时，还原就是删除，而操作者没要求删除。界面里「保存全部（N）」是纯前端便利：逐个标签保存、一个失败不中断其余，wire 上没有任何新形状。
- **工作区能被搜索**，走 `GET /api/sessions/{id}/search?q=`：按子串找行，答案带 `files`（真读过几个文件）与 `truncated`（触到命中或文件上限），所以「没有这一行」与「没找遍」是不同的句子。点一条命中打开文件并跳到那一行。差异列表另有一个只在前端存在的切换：同一段统一 diff 摆成左右两列（左磁盘、右提交，行号取自 `@@` 头），对齐是呈现，不是第二次判定。
- **选中一段代码就能问 agent**，而且只发生在界面里：wire 上没有一个新形状，也没有一条新事件。在编辑器里拖出选区，选区上方出现「问 agent（第 A–B 行）」，按下它把这段代码按围栏块放进输入框，光标落在块后面，剩下的问题接着写、按 Enter 就是一条普通消息。发出去的是**整行**，不是从鼠标落点开始的那半截——按钮承诺的是行，内容就必须是那几行（真机上原来的实现发的是 `t line5 = 5;` 这种从列中间切开的半个词）。按钮按下时不抢焦点，否则人接着敲的头几个字会掉进按钮里；选区超过 400 行或 16,000 字符时只附前一部分，并在消息里说明还差多少。它不做的事同样是刻意的：不替你发送、不猜你要问什么、也不把选区变成一次工具调用。
- **改过的行在编辑器里标出来，一个文件可以就地退回提交版本**，同样没有新形状：它读的是已有的 `GET /api/sessions/{id}/diff`，写的是已有的 `POST /api/sessions/{id}/revert`（落 `file/revert`）。打开一个文件时读一次它自己的 diff，行内画橙色底、行号栏留一道橙边，编辑区上方一行「与提交版本相比：+N −M」和「撤销这个文件」。三件刻意的克制：①条子说的是**与 git 提交的版本比较**，不是「agent 改的」——日志里存的是摘要不是内容，服务端根本没有「哪几行出自模型」这份信息，写了就是替别人的工作瞎猜，所以那句话只在悬停里说清谁分不出；②撤销只报告意图，落盘仍是 store 的事（只读会话、摘要过期这些决定不该有第二个地方再做一遍）；③标记只在**打开了这个文件**时才读、才画，没问过就不画——「没改动」与「没问过」在界面上必须是两句话。换文件时旧答案按路径丢弃，晚到的答案不会盖掉新文件的标记。
- **按轮的改动视图**，一个按钮把中栏从编辑器切成「第 N 轮 · k 个文件 · +A −B」，点一条回到那个文件的第一个改动行。它仍然没有 wire 上的新形状：`tool/result` 的 `meta` 本来就是自由格式，所以行信息是 `fs_write`、`fs_edit` 自己报的——`path`、以及 `lines{added, removed, ranges[{from,to}]}`，段是**新文本**里从 1 起的闭区间，最多 200 段；文件大到没法逐行对齐时给一个 `coarse` 整段，比较撞上上限时给 `cut` 说这只是前缀。规矩是「没有强过说错」：旧文本读不出来（新文件、二进制、不是 UTF 8）或任一边超过 20,000 行，就只报 `path` 不报 `lines`，界面上宁可什么都不显示；一个字节都没变的保存、末尾换行出现或消失，都不声称任何行。折叠由前端做：事件信封的 `turn` 把同一轮同一路径的多次写入并成一条、`ranges` 只留最后一次、`writes` 累加，所以它回答的是「这一轮结束时文件里哪些位置变了」，不是「每一次写改了哪里」。它**不等于**「agent 改的」：只有报告了行号的工具写入才在里面，`shell` 命令改的文件不在其中——空状态就把这句话说出来，而不是让人以为这一轮什么都没动。

- **别人写过的文件，编辑器自己跟上**：会话日志里最新一条带 `lines` 的 `tool/result` 就是信号（`latestWrite`），会话 store 把它作为 `agentWrite{seq, path}` 发布，工作台看到 `seq` 变了就重读那个文件与它的 diff。所以 agent 在自己打开着的文件里写字时，文字和橙色标记会自己变，不必先关标签再开。`seq` 进依赖列表是因为同一个文件连写两次是两条事件，只按路径判断第二次会看不见。三种情形分开处理，这不是没想清楚：①不是当前标签的写入不看，换个文件才看；②当前标签读还没回来时不看，那次读本来就会带最新字节；③当前标签有**未保存草稿**时不覆盖——草稿只在这个窗口里存在，重读等于替人删掉键盘敲出来的东西——只在条子上加一句「磁盘上又写了一次，保存会冲突」，而保存本来就会以 `conflict` 拒绝。判据仍是 `meta.lines`：读工具也会报 `path`，拿它当「写盘」会让人读一眼文件就被判定草稿过期。
- **读不到会话的时候，页面会自己再试，再不行就留一个「重试」**：首屏那几读（`GET /sessions/{id}`、第一页事件、以及流断过之后的重同步）以前失败一次就只剩一条只能「关闭」的红横幅，而那句话读起来像是「你刚才那个操作失败了」——可屏幕上根本没有事件，转录不是真相。现在 `isTransientFailure` 把两类失败分开：没到服务器的（`fetch` 拒绝，浏览器报 `TypeError: Failed to fetch`）、5xx、429、408 都算能自己好的，按 400 ms / 1.2 s / 3 s 退避各试一次再报；401、404、协议版本不符这类重试一万次也一样，第一次就报出来，少让人等四秒。重试用尽或终态失败时，状态从 `actionError` 里独立出来叫 `loadError`，带一个「重试」按钮走 `store.reload()`；重同步失败也走这条，因为那时候滚上去的转录同样不是日志本身。刻意没做的是无限重试：一个 401 变不成 200，一直转只会让人以为网络卡了，而不是让他去检查令牌。
- **界面上的错误横幅现在只露两行**，剩下的按一下才展开（`D:\agent-evolution\web\src\components\ErrorBanner.tsx`，`COLLAPSED_LINES = 2`）。这是一条从真机截图上量出来的改动：一次失败的栈有三十多行，整段塞进 `p.banner-error` 会把输入框顶出屏幕，而人要看的往往只是第一行的类型和第一个帧。写法上刻意把 `title` 和正文拼进同一个文本节点（不是两个 `span`），否则中间会多一个空白节点，`textContent` 就不再是那句话本身——测试断言的是那句话。`SessionView` 的两处横幅（首读失败的 `loadError`、操作失败的 `actionError`）已经迁过去；`SessionList`、`Presents`、`TeamBoards`、`App` 里还有旧的整段写法，那是同一件事的下一次。
- **差异列表里 `+++`/`---` 的判据带上了尾随空格**（`web/src/components/ide/DiffList.tsx` 的 `lineClass`）。原来 `line.startsWith('+++')` 会把一行内容 `+++bar` 当成文件头染成 meta 色——真的删掉一行以 `++` 开头的内容就会撞上。判据改成 `line.startsWith('+++ ')`，出处是 deer-flow 的 `frontend/src/core/workspace-changes/summary.ts:30`，它的注释明说了这个坑。
- **并排差异不再把右列推到屏幕外**：`.wb-side` 曾经写着 `min-width: max-content`，真机上量到表格 1861px 铺在两列上（各 912px），而这段 diff 最长的一行只有 38 个字符。根因不是长行，是表里有一行 `colSpan={4}` 的整宽行，Chrome 把跨列的 max-content 摊到每一列，约 2.35 倍。删掉那条声明、保留 `width: 100%` 之后，同一条 diff 在 1600 宽的窗口里是 892px 两张 446px 的列，长行依旧由外层 `.wb-diff` 的 `overflow-x` 接管，没有丢失横向滚动。没有跟进 VS Code 那个 900px 以下自动切成单列的 `renderSideBySideInlineBreakpoint`：我们的切换是用户按的，按了就说明他要看两列。
- **工具调用从三块折叠卡片压成一行**（`web/src/components/transcript/ToolCard.tsx`）：头就是一行——▾、工具名、参数里第一个字符串压成的提示（`argHint`，60 字符后加省略号，全文留在 `title` 里）、调用 id、状态、错误码——点这一行才展开参数/输出/元信息。判定 `const open = chosen ?? failed;`：失败的调用自己展开（不然人要为一个「失败了」多按一下），但读者一旦按过就以读者为准。截断提示「已在 64 KiB 处截断」也移进了头部，因为收起状态下那恰恰是最该看见的一句。改前右栏一屏只放得下两个调用，改后十来个。
- **终端是一条行式命令通路**，走 `GET /api/sessions/{id}/terminal`：WebSocket 升级、子协议 `agent-evolution.v1`，与事件流共用 `ws_upgrade` 这一个握手函数。一个人敲一行，服务端先写 `terminal/run`（写不进日志就不跑），起进程，stdout 与 stderr 按 UTF-8 字符边界实时回传（子进程按控制台代码页写的字节，例如中文 Windows 的 GBK，先在 runner 里解码，所以 `output` 与两条尾巴都是 UTF-8），结束时写 `terminal/end`——退出码、耗时、`cancelled`，以及两条流各自的末 4 KiB（`TAIL_BYTES = 4 << 10`；实时流另按每流 1 MiB 截断并留一条说明）。可取消：`cancel` 走 `crates/exec` 已有的杀进程树，取消不写第三条事件，`cancelled: true` 就是记录；socket 关掉时正在跑的那条同样被取消，不留看不见的进程。read-only 会话根本不提供它（`new_terminal` 为 `None`，升级前就 403）。它比 `shell` 工具多一层：沙箱 enforcer 逐条装在子进程上，而 `--sandbox` 过去只影响策略层提供哪些工具、不约束子进程。它**不是** PTY：不是持久 shell，跑不了全屏 TUI，没有交互 stdin（子进程 stdin 是 EOF），也没有超时——只有 `cancel` 或关掉 socket 能让一条 build 提前结束。理由与取舍见 [14-adr-terminal.md](14-adr-terminal.md)。agent 侧另有 `pty` 工具（Windows ConPTY、仅 `full-access`），它是独立会话，不复用这条面板终端通路；见 [22-adr-agent-pty.md](22-adr-agent-pty.md)。

- **`shell` 工具起的每个子进程现在都装进同一个 enforcer**，与终端那条通路共用一个桥（`crates/cli/src/remote/exec_sandbox.rs`）。这不是新承诺，是补上一个一直没接的线：`--sandbox workspace-write` 以前只决定「哪个调用要被问」，`ShellTool` 从头到尾没拿到 sandbox，所以修前用真二进制做过对照——`workspace-write` 下的 `echo escaped > D:\tmp-shots\escaped-proof.txt` 成功写到了工作区外；修后同一条命令以 `Access is denied.` 失败（`meta.sandbox = windows-job-object+appcontainer`），而工作区内的写照常（`exitCode = 0`）。`full-access` 仍然拿到那个什么都不做的 enforcer，行为不变。

  同一处还修掉一个从终端第一天就存在的输出缺陷：`echo abc` 会打成 `abc"`，`ver` 直接变成 `'ver"' 不是内部或外部命令`。原因是 `agent-evolution-exec` 先把 raw 命令行交给 `Command::raw_arg`，然后才让 enforcer 包一层，而 Windows 的包装器要按 program + args 重建命令行——`raw_arg` 的文本不在 `get_args` 里，于是整行被当成一个参数重新加引号。修法不是把顺序调过来（那会让包装器先分词再逐参数加引号，`echo "a&b|c"` 会静默塌成一条带管道的命令），而是让原始行走 `AGENT_EVOLUTION_EXEC_RAW_CMDLINE`：runner 在 apply 前写入，包装型 enforcer 把它取进 payload 并删掉变量，包装器逐字追加到子进程命令行尾部；没有包装的 enforcer 不动它，runner 自己追加并清理。变量名在 `agent-evolution-exec` 与 `agent-evolution-sandbox` 各声明一次（两个 crate 互不依赖），由 `crates/cli` 的一条测试钉住两边拼写一致。真机对照：终端 `echo abc` 输出 `abc`，`echo "a&b|c"` 输出 `"a&b|c"` 只一条命令，`shell` 工具 `echo abc` 的 `stdoutBytes` 是 5，越界写仍然 `Access is denied.`。

  代价要说清：**第一次**在机器上跑受约束的子进程，AppContainer 要重写祖先目录的 DACL，本机实测 60–90 秒（`agent-evolution: sandbox: granting read access to C:\Users\…\AppData\Local for the first time (11685 ms)` 这样几行），之后同一条命令暖跑 200 毫秒级。这笔钱原本按**工作区**付：祖先的 traverse ACE 授给每工作区自己的 package SID（profile 名按工作区路径哈希，`agent-evolution.sandbox.{hash:016x}`），所以每个新工作区的第一条命令都要再等一次，e2e 用例就是被这一分钟拖到 120 秒超时上炸的。现在祖先的 traverse ACE 改授给一个本项目所有容器共享的 capability SID（`S-1-15-3-2048-40`），工作区本身仍只授给那个工作区自己的 package SID——**数据隔离没变，只有「穿过祖先目录」从每工作区一次变成每机器一次**（验收测试量到第一块新工作区 61 秒、第二块 5 秒内，改前同样的第二块要再付一遍）。这个 capability 不单独给予任何访问权：它只出现在 traverse ACE 上，而 traverse 只让人走到路径、不能列目录或读文件。剩下的账是每台机器第一次的那一分钟，它发生在子进程里，所以会算进那条命令的耗时（`shell` 工具默认 120 秒超时仍然够，但一台更慢的机器上这笔账要和命令本身抢同一份预算）。

  读路径集合也走同一类共享，但共享的不是 traverse，而是**读本身**（2026-12-07）：`sandboxAccess.read` 里的整组绝对路径先规范化（`/` 统一成 `\`、ASCII 小写、去尾部分隔符）、排序、去重，再用 FNV-1a 生成一个 `S-1-15-3-4096-<十进制32位值>` capability。整组路径的读 ACE 只授给这个 capability，token 只在读集合非空时携带它；工作区写授权和 `sandboxAccess.write` 仍按工作区 package SID，不会因为共享读集合而互相可写。Windows 只接受命名空间后的一个 capability 值，所以这里是 32 位，不能像旧草案那样再挂一个 64 位尾巴——`ConvertStringSidToSidW` 对四个 subauthority 会回 `安全 ID 结构无效`，且 subauthority 必须写十进制，十六进制里的字母同样会被拒。效果是同一组读路径在第一个工作区付一次 DACL 重写，后续工作区复用；换一组路径就是新的 capability，第一次仍要付一次。旧版本留下的 per-workspace 读 ACE 不会自动删除，也不会继续增长；代价是升级后第一个新工作区可能还要为旧路径重写一次。验收：`a_read_set_has_one_stable_capability_whatever_its_order`（顺序/大小写/斜杠/重复同 SID，不同集合不同 SID，十进制结构）、`a_read_set_grant_is_recognized_on_the_second_visit`（ACL 上的 trustee 是读集合 capability，不是 package SID）、`windows_reads_are_granted_only_where_asked` 与 `a_fresh_workspace_does_not_pay_the_ancestors_again` 在真机通过。

  `%TEMP%` 的写授权是第二个按工作区付费的地方，修法不是共享 capability。旧行为把 `%TEMP%` 授给每工作区自己的 package SID、带 `SUB_CONTAINERS_AND_OBJECTS_INHERIT`：每来一个新工作区，Windows 就重写整个临时目录子树的继承，并永久多一条该工作区的 ACE。本机 `Get-Acl %TEMP%` 量到 **282 条 ACE，其中 278 条是 `S-1-15-2-*` package SID**，单次授权 **80–100 秒**，两条并行 shell e2e 因此卡在 120 秒线上。先试过把 `%TEMP%` 授给一个所有容器共享的 capability：`windows_reads_are_granted_only_where_asked` 立刻抓到它让容器读到了本该被拒的临时文件，于是放弃。现在的做法是**每工作区私有 scratch**：`run_in_container` 看到 `extra_write` 里的 `%TEMP%` 时，改用 `%TEMP%\agent-evolution-scratch\<profile-hash>`，只把这个小目录按工作区 SID 授权，并通过显式 Unicode 环境块把子进程的 `TEMP`/`TMP` 指过去。`%TEMP%` 根的 DACL 不再被改，新工作区不再产生新 ACE；本机遗留的 282 条 ACE 不会自动清理，但不再增长。验收：12 条 e2e **2.95 秒**，scratch 写测试 **0.14 秒**，而旧路径单次授权 80–100 秒；未授权 `%TEMP%` 文件的拒绝测试也恢复通过。

### 工作台（能力包）

一个会话跑在哪个能力包下，现在是日志里的事实，而不是进程启动时的一个开关：

- **包是 Markdown**：`workbenches/<slug>/WORKBENCH.md`，frontmatter 声明 slug/name/description/emoji/dock/tabs/tools/deny/skills/experts/model，正文就是系统提示词，字节原样（保 CRLF）。新 crate `crates/workbench` 在 L1、只用标准库，解析是拒绝式的：读不懂就报错并指名文件与修法，因为一个漏写的 `tools:` 会让只读评审者变成能跑命令的角色。四个内置包 general/chat/coding/writing 由 `include_str!` 编进二进制，扫描根按 slug **覆盖**而不是替换——否则用户写一个自己的 coding 就丢了 general。
- **工具装配先白名单再减 deny，deny 赢 allow**，而且过滤发生在 team/subagent 两个桥注册**之前**：那两个桥把同一个注册表交给子代理执行器，晚一步过滤，被收走的工具就会经子代理原样回来。包点名了本构建没有的工具时立刻失败并指名是哪个包要哪个工具，而不是安静地少一个能力。
- **两个入口都接了**：`agent-evolution chat --workbench <slug>` 与 `agent-evolution web --workbench <slug>`，默认 general。每一轮都从日志重新折叠当前 slug，所以重启之后切换仍然成立；日志记着的包赢过命令行。未知 slug 是退出码 2 **且不留任何会话文件**——这条是 e2e 抓出来的，校验原本排在创建日志目录之后。
- **服务端三条改动**：`GET /api/workspace/workbenches.ts` 交目录（**不含提示词正文**，那是作者写给模型的话，不是给浏览器的）、`POST /api/sessions` 接受可选 workbench、`POST /api/sessions/{id}/workbench` 换包（要幂等键；有一轮在跑时 409，因为那一轮已经拿着旧工具集与旧提示词；重放读回那一行记录的 body，而不是按今天的状态重算）。契约见 [api.md](contracts/api.md) §4.24/§4.25，双语。
- **一个行为变化要说清**：默认包接上之后，每轮第一条模型消息是 system。旧的 cli 契约写着 `--system` 不记进日志，那与实现不符，两处都已改正；两条 e2e 断言因此加强成核对角色序列与包标记，而不是数消息个数。
- **前端阶段一已进**：界面换成 DSH 式三列外壳（左栏导航 / 中列对话 / 右栏停靠），左栏取代了原来的会话列表页，新增新建会话页（按能力包建会话）、会话头部的工作台切换器（日志没记录时显示「未记录」，不猜成 general）、外观设置页（亮/暗/跟随系统）。原来的 IDE 三列壳加了 `dock` 模式变成右栏的文件页，由 portal 常驻挂载，所以关闭右栏不丢标签与草稿。判据：web 63 文件 / 702 测试通过、tsc 与 bundle budget 干净；真机探针（Edge headless + CDP）外壳 58 条、停靠与手稿 31 条、设置页与过程三档 22 条，全过，第一轮抓出四个真缺陷（侧栏没有可见开关、窄屏抽屉关不掉还压住中列、抽屉模式中列被隐式轨道挤歪、导航列写死 232px 露出 48px 底色并画双边框），都已修并补了会在旧代码上失败的单测。复跑又判明两个瞬时失败，顺带修掉一个真缺口：工作台 store 的六条读路径原本一次都不重试（服务器每个响应都 `Connection: close`，浏览器挑到已关的 socket 就留下一块死面板），现在接上与会话 store 同形的重试阶梯；头部在详情读回来之前写「读取中…」，而不是过早断言「未记录」。**停靠 chrome 已接**：右栏 tab 条、全屏、每会话状态都由包声明的 `dock` 与 `tabs` 驱动（none 不开、files、terminal、manuscript），手动开合/切页/全屏不会被包改回去；文件、终端、手稿三页已接，DSH 的浏览器页没有搬。停靠状态只在内存里，刷新即重置（与 DSH 一致）。设置页六节（外观、过程、工作台、能力、沙箱、关于）已接，字号真的改像素（覆盖正文、代码、终端与工具输出，侧栏等次要标签仍固定），过程可见性三档默认「标准」，沙箱节**没有任何可用控件**——界面上能放宽沙箱的开关就是后门。当时仍然只解析不强制的是包里的 `skills` 与 `experts`（后来已生效，见 [15-workbenches.md](15-workbenches.md) §8）；界面文字也还没有 i18n（仍是写死的中文）。用户指着截图说「UI 做的不对」之后又修了六处（左栏会话标题、空态分成三句事实、composer 上下两段、工具面板与右栏空态折叠、中列 748px 去分隔线按 4/12/16 分级行距），并把 WS 快照的 session 冻成八键 `StreamSession`——title 只进 HTTP 面，冻结语料零改动，客户端合并快照而非替换；真机探针 19 条全过。之后又把 DSH 的聊天呈现组件真搬了一个切片进来（`web/src/vendor/chat/`，MIT 随目录）：AssistantMarkdown/ReasoningRow/UserContent 逐字搬、框架缝重写成本地 shim、容器层与虚拟化不搬，代码块工具条（复制/换行）真机验过剪贴板内容；reasoning 与附件卡因日志投影暂无挂点只单测覆盖。第二批（消息动作条、压缩标记、运行时钟与蓝鲸尾）照同样办法搬了，运行时钟真机验过位置/时长/断开暂停；压缩标记与「从这里分支」暂无真机挂点，清单与限制见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.6/§4.7/§6.2/§6.3。第三批把聊天列的结构也搬了（按轮分组、过程折叠、回合尾用量，`web/src/state/transcript/chatEntries.ts` 与 `web/src/components/transcript/ChatFlow.tsx`），真机 23 条断言抓出三处真缺陷并修掉（直播中的会话一行不画、过程头露出 `fs_write`、空正文的工具步骤被算成一条回复），清单、A/B 读数与未搬部分见同文档 §4.8/§6.4 与 §7。第四批把过程组换成 DSH 原件——用户问「你是直接把组件搬过来的还是自己重构写的？搬过来呀」，于是从 `app.asar` 解出 `dsh-client-ui-chat` 的 TypeScript 源，`ChatGroupSeat`/`ChatNodeSeat` 与 `use-disclosure`/`use-process-scroll`/`step-process`/`render-entry`/`chat-nodes`/`group-tree`/`turn-process`/`store` 逐字搬进 `web/src/vendor/chat/`，只改 import；设计系统（`dsh-client-ui-primitives` 不在 asar 里）仍是本地 shim，适配层 `web/src/components/transcript/ChatProcessGroup.tsx` 只做三件事：把行包成过程组、喂四个钩子替身、叶子回落到本树的 `TranscriptRow`。收起状态用一条 CSS `:has()` 替 `flow-motion` 的高度动画（代价：收起的 body 仍在 DOM 里，所以测试判可见性要顺 `aria-expanded`），详细档改成 DSH 的 flat、不折，整回合折叠刻意不接。过程头措辞换成 DSH 的 `processTitle`，只报活动不报次数。真机 23 条断言全过；未搬的（`MessageItem`、回合尾 `TurnTailNodeView`、`TurnUsagePanel`、DSH 的工具卡、`use-chat-viewport` 等）见同文档 §7。取舍与判据见 [15-workbenches.md](15-workbenches.md)，搬了什么与 MIT 归属见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.5/§6.1 与 API 侧 §4.24/§4.25。

### 回合导航轨（2026-11-23）

右侧那条刻度轨（`TurnNavigator`）已搬并接进 `web/src/components/transcript/Transcript.tsx`：两轮以上才出现，点刻度跳到那一轮，悬停给出该轮提问预览。真机上它先是「画出来了但点不动」，两个根因都不在轨道本身：①我测的是重建之前那个服务器进程（页面上跑的还是旧包的哈希），排除 `crates/server/build.rs` 之后才发现；②虚拟化器**从来没量过行高**——rows 一次到达那帧 `range()` 用的是旧 key，一行都没渲染、没节点可量，补渲染的 effect 依赖没变不会重跑，行高永远停在估计值 48，总高 288 比视口 727 还小，`maxScrollTop()` 就是 0。修法是把量高挪进一个每次提交后都跑的无依赖 `useLayoutEffect`，只有量出变化才补渲染；护栏是「量到 0 不采信」（jsdom 里所有盒子都是 0 高，喂进去会让窗口无限扩大，两个 5000 行用例当场崩成 `Maximum update depth exceeded`）。修后读数：`.transcript-inner` 288px → 912px，点第 1/第 2 刻度 `scrollTop` 0/185。依赖决定：装了 `@tanstack/react-virtual@3.14.28`（DSH 打进 bundle、asar 里没有源码；不装只能自己写替身，那就不是逐字搬）。两条操作教训值得记：Windows 上不能覆盖正在运行的 exe（`Copy-Item` 失败而 stdout 只打旧哈希，会误判成编译没生效）；前端改了必须重编进二进制（`vite build` → 触碰 build.rs → `cargo build` → 重启），只 `vite build` 再刷新看到的是旧包。细节见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.14/§6.9。

- **DSH 聊天列的第五到第七批（真搬，不是照形状重写）**：`MessageItem`（用户气泡、引导气泡、本地提交回声、重试行、回合错误、超限提示）、`AssistantNodeView`（助手行渲染器）、`ChatFlow`（流程容器：条目→节点座位/过程组、待提交输入、运行时钟的插入顺序）都逐字搬进 `web/src/vendor/chat/`，只改 import。用户气泡与助手行已接到 `TranscriptRow`（提交 `ed3f3ad`、`ce9644a`），`ChatFlow` 只搬入未接（`a2275cf`）——它要求的 `entries`/`pendingInputs`/`useChat`/`useSession` 是流程层的职责，接它等于换掉虚拟化与滚动锚定。契约层继续是手写子集：原件的 `dsh-client-ui-conversation` 在 asar 里，但照抄它的 import 闭包会拉进 299 个文件 / 2.47M 字符（各包的桶文件把整个平台卷进来）；`dsh-client-ui-primitives`、`dsh-client-store`、`dsh-client-ui-slots` 确实不在 asar 里，设计系统与 store 永远是我们自己的一层。**名字也清了**：`vendor/dsh-chat` → `vendor/chat`、`--dsh-*`/`--dsw-*` 令牌换成 `--chat-*`/`--alias-*`/`--ui-*`、`DshChatGroup` 一类组件改名、`16-dsh-ui-port.md` → `16-chat-ui-port.md`（同为 docs 目录下）；逐字搬来的版权头与 MIT 归属保留（许可要求）。随后用**真会话**截图时抓到两处只有真数据才会暴露的缺陷并修掉：一轮 12 次工具调用被画成八组「运行命令」（不可见行先 `flush()` 再计数，标准档每一步都切断了过程组）、用户消息的气泡皮丢了（`renderFactorySlot` 跳过 DSH 的气泡链，而 `.bubble` 是 `display: contents` 的空壳）。清单、逐件表与读数见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.11/§4.12/§4.13/§6.7/§6.8。

- **DSH 聊天件的最后两件（2026-11-23）**：`StatsPills`（回合统计小条）已逐字搬进 `web/src/vendor/chat/chat/`，配套补了 `contract/turn-metrics.ts` 与三个替身类型（`agent-types` 的 InboxState、`token-meter` 的 TokenUsageProjection、`session-stats` 的空导出），`PerformanceUsageMode` 按原件从 `'summary'|'detailed'` 改成 `'compact'|'detailed'`。它能编译但**没有接线**：它读 `ChatSnapshot.legacy.nodes`，节点要带回合号与步骤时间轴，而我们的行投影不产生这两个字段——硬接会让「3 轮 5 步」变成编出来的数。`ChatView` 试搬过，`tsc` 报 114 行，全是同一类缺口：分页（`loadOlder`/`loadThrough`）、分组视图 `views.grouped('chat')`、整日志投影（`turnOutline`/`inbox`）、划词交互、会话级滚动位置存储——补齐要么喂假值，要么先搬 DSH 的会话/投影层，等于换掉我们的事件流架构，所以撤出并记为阻塞，六行依赖面表在 [16-chat-ui-port.md](16-chat-ui-port.md) §4.15。留一条教训：删 `ChatView.module.css` 会让已接线的 `ChatNodeSeat`/`RunningStatus` 一起挂；恢复要从 HEAD 取，从解包目录原样拷回会把改名回退 38 处。

  `StatsPills` 随后**接上了**：新增 `web/src/state/transcript/sessionStats.ts` 把行投影折成原件认的两种节点，新增 `web/src/components/transcript/ChatStatsBar.tsx` 把它挂在 composer 上方（DSH 的 dock 位置），只接活动条——轮数取 `turn/start`、步数取已落定的 `assistant/message`、模型用时取它的 `durationMs`、工具用时取 `tool/result.meta.durationMs`；首 token 时刻当时本树没记（2026-11-30 已补：`assistant/message.firstTokenMs`，契约 §4.0.20；旧日志仍留空），`firstTokenTime` 一律 `null`，于是 TTFT 与解码速度留空而不是算错。**用量条没接**：契约里 `usage.inputTokens` 没写是否已含缓存读取，两种读法差一个 `cacheReadTokens` 的量级，接上去就是猜。真机读数「2 轮 · 17 步 / 模型用时 35.2 秒 / 工具用时 25.1 秒」，与脚本直接读 jsonl 重算的 `turns=2, steps=17, llmMs=35193, toolMs=25063` 逐项一致。web 65 文件 / 711 测试、`check.ps1` 绿（Rust 1627），细节见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.16/§6.11。

  **用量条与思考随后都接上了（同一天，2026-11-23）**：两件「搬了没数据」的件不是靠猜填平的，是先补数据面再接线。思考走 `assistant/message.reasoning`（`crates/llm/src/providers/sse.rs` 早就在解析 `reasoning_content`，但 `crates/agent` 从来没落盘；现在 `consume`/`StreamOut` 累加，payload 可选写入，**永不并进 `text`**，且「正文或思考任一流出就不重试」——否则一次重试会把同一段思考写两遍）。用量走 `Usage.uncachedInputTokens`：SSE 侧 `prompt_tokens - cache_read`（只在 `prompt_tokens > 0` 时做），缺省含义写死为「没报」而不是零，`usage_payload` 对 `Some(0)` 也照写（全都命中是事实，不是缺失），CLI 的 `--json` 只在每一步都报了它时才给（否则那个和是看起来精确的下界）。前端会话级 `tokenUsageOf` 与回合级 `TurnTail` 用同一条规则：**任一条拆不开就一个桶都不给**，宁可这条用量条不画。真机（假 provider 发 `prompt_tokens=100` + `cached_tokens=40`，即含命中口径）14 条断言全 PASS：思考披露默认收起、点开有全文；用量条 `120 tokens · 缓存命中 40%`，对话框四行 `输入（未命中缓存）60 / 缓存读取 40 / 输出 20`；回合尾写 `120 tokens` 而不是 `140`。web 65 文件 / **727** 测试、`check.ps1` 绿（Rust **1633** / 118 套），`bin/agent-evolution.exe` SHA-256 `41E8B1CD…`，细节见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.17/§6.12。

  **聊天容器换成了 DSH 的（同一天，2026-11-23）**：用户拍板「直接搬 dsh 的，后续再改 UI」，于是 `ChatView.tsx` 与五个滚动/划词控制器（`use-chat-viewport`/`use-chat-scroll`/`use-chat-navigation`/`use-chat-reading`/`text-interaction`/`text-selection`）逐字进树，契约与 primitive 替身补到能编译，再由我们自己的两个文件把它接上：`web/src/state/transcript/chatSnapshot.ts`（条目 → 节点 + 广播源）与 `web/src/components/transcript/ChatViewHost.tsx`（23 个 props 与两级插槽）。**默认路径已经是新容器**，老的虚拟化 `Transcript` 留在 `localStorage['agent-evolution.chatView']='off'`。如实回答「没有」的：`hasMore=false`、无 older 分页、`useChatNodeProcess` 返回 undefined（不做 DSH 的整回合折叠）。代价是 ChatView 不分页也不虚拟化，长会话整列渲染——所以留了那个一键退回的开关。滚动位置与 `openFile` 随后也接上了（见下一段）。细节见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.18 与 §6.13；真机 15 PASS、探针读数（列宽 748、跟随尾部、回到最新、回合轨）都在 §6.13。

   **随后补上两处真空（同一天）**：①助手正文里像路径的片段现在可点，点了开右栏文件面板并跳到那一行——这一条原本是「潜伏」的（`openFile` 在 ChatView 里只有两个调用方，而助手行的 `fileMentions` 是 undefined，所以没有可见入口）。落点：`web/src/state/workspace/openInWorkbench.ts`（会话内广播，没人订阅就返回 false，调用方必须据此拒绝）、`ide/Workbench.tsx` 的订阅、`Markdown.tsx` 的 `setFileLinkOpener`/`looksLikeFilePath`。**踩到的坑**：`BlockView` 是 memo，opener 挂载后才注册，只在渲染时读模块变量会让首屏段落永远停在纯文本，必须 `useSyncExternalStore`。②阅读位置改成按会话存浏览器本地存储（`web/src/state/transcript/chatScroll.ts`，键 `agent-evolution.chatScroll.<sessionId>`）。**这里有一个真缺陷**：宿主原来只在 `useLayoutEffect` 里广播快照，而子组件的 layout effect 先跑 ⇒ ChatView 首帧读到空快照 ⇒ `restore()` 的兜底把 raw `scrollTop` 写回、被 clamp 到地板 ⇒ `nearBottom` 恒真 ⇒ `commit` 执行 `store.save(null)`，把读者存的位置当成「按了回到底部」抹掉。修法三处：`source.update` 移到渲染期、新增 `announce()` 在 `useLayoutEffect` 里只广播、`use-chat-reading.restore()` 里兜底落点一律不算贴底。还有一件只有真机才会看见的事：右栏收起时是 **0px 宽的轨道**，文件面板 portal 在里面、标签真的开了，人看到的是「点了没反应」——所以 `SessionView` 在宽窗口订阅同一条广播，右栏没开就先展开它；窄窗口不订阅，请求如实失败并说明原因。web 69 文件 / **751** 测试；真机 `verify-link6` 8 PASS、`verify-link7` 6 PASS。细节见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.18 第 5 条与 §6.14。

   **随后把外壳的配色与左栏形状对到 DSH 的实测值（同一天）**：用户说「UI 好像跟 dsh 的界面 UI 不一样」，于是用 `PrintWindow` 抓了 DSH 真窗口（它没开 remote debugging）、按像素取样，再用 Edge headless 量我们自己。四个值是实测差：侧栏 `rgb(27,27,28)`（我们原来 35）、对话列卡片 `rgb(21,21,23)` 圆角 8px 浮在上面（原来与窗口同底）、顶部条与左栏同色（原来 44）、composer 盒 `rgb(44,44,46)` 圆角（原来 35 无圆角）。根因是色板里根本没有 27 这一档，侧栏借用了 875 —— 所以补 `--static-neutral-bluish-900` 与语义别名 `--alias-bg-nav`，三层主题各一份，而不是改 875 的值。左栏另有三处形状差异：分组标题改 `workspaceName`（路径最后一段，完整路径进 title），文件夹图标用纯 CSS 线框（emoji 在深色底上是彩色的），分组标题不再挂计数。web 69 文件 / **752** 测试；`check.ps1` exit 0 `check: ok`；`bin/agent-evolution.exe` SHA-256 `456B775A9443CC6EC458A45164C335F51D03432F94AE442F4DDA212B700FE37D`。细节与两侧读数见 [16-chat-ui-port.md](16-chat-ui-port.md) §4.19 与 §6.15。

### agent 能力补齐：并行工具调用（2026-11-23）

参考实现（DSH）的 `executeToolBatch` 会按每个工具的执行模式分组、默认 10 路并发；agent-evolution 原本 `run_tools` 严格一条一条跑。补的方式不是把并发当成默认，而是让**工具自己声明**能不能重叠：

- **声明面**：`crates/tool/src/boundary/contract.rs` 的 `Tool::parallel_safe()` 默认 `false`，`crates/agent/src/loop/tool.rs` 的 `ToolExecutor::parallel_safe(name)`（历史别名 `ToolRunner`）也默认 `false`——未声明即不许重叠，这是唯一诚实的默认。`Registry::parallel_safe` 对未知名返回 `false`（fail closed），`Executor::parallel_safe` 转发给三个真实适配器（`crates/runtime/src/wiring/mod.rs` 的 `ExecutorRunner`、`crates/cli/src/chat/chat/approvals.rs` 的 `ToolRunnerAdapter`、`crates/subagent/src/runner/runner.rs` 的 `ChildToolRunner`）。只有七个纯观察工具答 `true`：`fs_read`/`fs_glob`/`fs_grep`/`read_image`/`read_pdf`/`web_fetch`/`web_search`；写工具（`fs_write`/`fs_edit`/`shell`/`todo_write`/`present`/`worktree`）全部保持 `false`。
- **调度**：`crates/agent/src/loop/tool.rs` 的 `ToolAdmission::batch_end` 把**连续**的 safe 调用切段；`ToolExecutor::execute_batch` 是批次执行边界，默认实现按 `Options::max_parallel`（新常量 `DEFAULT_MAX_PARALLEL = 10`）`chunks` 分块并用 `std::thread::scope` 起线程。运行时 `ExecutorRunner` 覆盖它，把每组交给 `Executor::run_batch`（`crates/tool/src/execution/executor.rs`）：线程范围落在工具闸门旁边，每个调用仍走 policy/审批/spill，结果按句柄顺序 `join`；`run_tools` 只负责计划、重复、钩子与落盘，不再自己起线程。CLI 的 `ToolRunnerAdapter` 与子代理的 `ChildToolRunner` 也覆盖了 `execute_batch`：前者只在多调用且不含编辑工具时走原生批次（单条或编辑仍走 `run`，`auto_verify` 不会被批次绕过），后者把整个组交给子代理 worktree 上的同一个 `Executor`。`ToolAdmission::execute_batch` 对未广告调用就地拒为 `unknown_tool`，它两侧已广告的调用仍走批次，不会因为一个陌生名字把整组串行化。不安全的调用是屏障：它两侧的调用不会重叠，所以「写之后读」的顺序一定成立。
- **顺序是契约不是副产品**：结果按**调用顺序**落日志，而不是完成顺序。有一条测试专门钉这件事（慢 200ms / 中 40ms / 快 1ms 三个读，完成顺序是倒的，日志里的 `callId` 仍是 `slow,fast,fastest`）。
- **任一条返回错误时**：同组里已经发出的调用不撤回（只有只读工具会被标成 safe，所以代价是「多发了几次读」）；工具 panic 只让那一条变成 `Refused`，不带走整轮。审批仍是串行的——`Approver` 在调用线程上问人，并行组里混进需要审批的调用时它自己排队。
- **测试**：`crates/agent/tests/parallel_tools.rs` 六条（三条读真的重叠、结果按调用序、不安全调用永不重叠、宽度上限生效、宽度为 1 就是老的串行循环、并行组内的重复拒跑仍写一条 `repeat_refused` 结果而不是留下孤儿槽位）；`crates/tool/src/execution/executor.rs` 两条（原生 `Executor::run_batch` 真的并发、结果仍按调用序；不安全调用是屏障，读不会与写重叠）；`crates/tool/src/execution/registry.rs` 两条（声明来自工具本身且未知名是 false；内置工具的声明与副作用一致）；`crates/agent/src/loop/tool.rs` 一条单元测试（未广告调用在组中间时被就地拒绝，前后两段仍分别进批次）。整个 workspace 的通过数与套数见本轮 `check.ps1` 日志。
- **还差的**：参考实现能在批次里记录「跳过」（中止后未执行的调用各留一行）与「提前结束」（某一工具宣告整轮收工），agent-evolution 这两件都没有——中止时未开始的调用直接不跑、不留行。这一条写进了 `docs/agent-gaps.md` 的 I 节，与 `ask_user`、重复调用提醒、每工具超时、spill、自动压缩并列。
### agent 能力补齐：重复调用提醒（2026-11-23）

> 2026-11-29 补记：本节记录的是当时只有 advisory 的形状；`RepeatGuard::note` 后来改成
> `observe`，并加了第 12 次起 `repeat_refused` 的拒跑。历史保留不追改，现行说明见
> `docs/agent-gaps.md` I 节。

模型偶尔会拿一模一样的参数反复调同一个工具。参考实现在第 3/5/8 次给一句提示，不拒绝任何调用；这一版原来什么都没有，于是它可能一路重复到步数上限。

- **提示从哪来**：`crates/agent/src/loop/repeat.rs`。`RepeatGuard::note(name, args)` 按「工具名 + canonical JSON 参数」计数，第 3/5/8 次返回一句英文提示；`annotate(&mut [Message])` 扫一遍**从日志重建出来的**消息列表，把提示附在对应工具结果的末尾。
- **为什么不写成事件**：这棵树的不变量 I1 是「历史每轮都从日志重建」。提示若只进内存，重启就没了；若写成事件，就多了一种只为显示服务的记录。做法是让它是日志的**确定性推导**——同一份日志永远得到同一份历史。有一条集成测试专门钉这件事：跑完一轮再在同一份日志上起一个**新 agent**，第二轮发给模型的工具结果里仍然带着那句 #3 提示。
- **计数什么时候清零**：用户消息（包括 durable 的 steering 行与内存 steering 钩子）都会清零，因为它们意味着新的意图。这与参考实现「按 agent 计数、新用户消息清零」一致。
- **日志没有被改**：`tool/result` 的 `output` 仍然是工具原样返回的东西；测试里三条结果逐字是 `read:c0`、`read:c1`、`read:c2`，一条提醒都没有。
- **测试**：`crates/agent/src/loop/repeat.rs` 4 条单测（阈值序列 3/5/8、不同参数与键序、附加位置、用户消息清零），`crates/agent/tests/repeat_reminder.rs` 4 条集成测试（第三条第 #3 带提示且前两条不带、日志里只有工具输出、不同参数不触发、重启后重建仍带提示）。

### agent 能力补齐：每工具预算（2026-11-23）

一个工具能不能被时间打断，取决于它能不能在安全的地方停下。这一版原来没有任何按工具的时间约束：`shell` 有自己的进程超时，HTTP 有 20s 客户端超时，其余读工具想跑多久就跑多久。

- **为什么不写看门狗**：`Tool` 是 `&dyn Tool`，没有 `static` 生命周期，`std::thread::scope` 会在作用域结束时 join 掉那个线程——等于没超时；换成 detach，写工具就会在后台继续写盘，而日志里已经记了一条超时，那是对读者的谎。所以这里只做**协作式**：工具声明预算，执行器盖截止时刻，工具在能停的地方看它。不能自己停的工具（写盘、起进程）一律不声明，`None` 是唯一诚实的答案。
- **形状**：`crates/tool/src/boundary/contract.rs` 的 `Tool::timeout() -> Option<Duration>` 默认 `None`；`Call` 多一个 `#[serde(skip)] deadline: Option<Instant>` 与 `remaining()`。`skip` 是关键：截止时刻是这一次运行的调度事实，不该进日志、也不该进重放——测试逐字断言序列化出来的 JSON 里没有 `deadline`。
- **谁在用**：`fs_grep` 声明 30s，在每个文件之间检查；跑完预算就把**已经找到的匹配**一起交回，并说明「可能不完整」——悄悄返回半份结果比报错更坏。`fs_glob` 声明 20s，逐文件检查，报出已收集的条数。`shell` 不声明预算（长命令就是它的用途），但外层若给了截止时刻，它把命令超时夹到剩余时间里，`timeoutMs` 记生效值，`timeoutBudgetMs` 记是预算把它压下来的。
- **测试**：`crates/tool/src/lib.rs` 3 条（声明预算的工具真的读到截止时刻、不声明就永远没有、序列化里没有 `deadline`），`registry.rs` 1 条（只有 fs_grep/fs_glob 声明，fs_read/fs_write/fs_edit/shell/todo_write/present 都不声明），`fs.rs` 2 条（零预算的搜索与遍历各自报自己的预算秒数），`shell.rs` 2 条（外层截止压过模型请求的 60s、没有截止时不改模型请求）。`cargo test -p agent-evolution-tool --lib` 102 passed。
### agent 能力补齐：spill（2026-11-23）

原来只有截断：超限就丢中间，模型再也拿不回被丢掉的部分。现在大输出会整份落到磁盘上，transcript 里留开头和一句指路。

- **落点**：`crates/tool/src/execution/executor.rs` 的 `spill`，在 `Executor::run` 里**截断之前**调用——截断之后就没有原文可写了。文件是 `<工作区>/.agent-evolution/spill/<callId>-<毫秒>.txt`，transcript 里是前 4 KiB 加一句「完整内容在 `…`，用 fs_read 分页读」，meta 记 `spillPath` 与 `spillBytes`。
- **为什么必须在工作区内**：`fs_read` 对工作区外的路径一律以 `outside_workspace` 拒绝（`crates/tool/src/builtin/files/fs.rs` 的 `resolve_path`）。把原文写进数据目录更干净，但模型读不到——给一个读不到的引用等于没给。
- **写盘失败不撒谎**：保留完整输出，meta 记 `spillError`，不写 `spillPath`。错误输出根本不落盘：错误本来就短，搬进文件只会让失败更难读。
- **教训（这里已经踩过一次）**：`spill` 的预览按**字符边界**切（`head()`），不能按字节切——半个中文字符不是文本。
- **测试**：`crates/tool/src/lib.rs` 3 条 —— 5 KB 输出落盘且文件逐字节相同、引用路径能在工作区里读回；500 字节输出低于阈值时连 `.agent-evolution/spill` 目录都不建；工作区被占成一个普通文件时保留 5 KB 原文并记 `spillError`。`cargo test -p agent-evolution-tool --lib` 105 passed。

### agent 能力补齐：自动压缩（2026-11-23）

漫长的会话原来只有两条出路：模型自己想起调 `compress`，或者人来点一次 compact。现在轮次开始时自己会看大小。

- **触发点**：`Options::compact_after_bytes`（默认 `DEFAULT_COMPACT_AFTER_BYTES = 512 KiB`，0 关闭）。每轮构造完历史、发出请求之前，按历史字节数（正文 + 工具参数 + 图片字节）判断，超了就压缩一次。字节不是 token——这里看不到 tokenizer，而估大一点只会少压缩一次，是诚实的那个方向。
- **只写三个事件，和手动路径同一套**：`compaction/start{from,to}` → `compaction/summary{summary,replaces}` → `compaction/end{ok:true}`。事务在问模型要文本之前就开了，所以中途崩掉会留下一个读者能看见的孤儿，而不是一次静默的半写。
- **为什么能在轮次里做**：长这样的压缩不需要"删消息"——`Projection` 收到 `compaction/summary` 就把自己的消息表清空、只留摘要（`crates/session/src/history/projection.rs`），所以压缩之后**从日志重建**一次历史即可，模型看到的就是摘要加最近的轮次。日志一条都没改。
- **失败不隐藏**：摘要为空或 provider 报错时写 `compaction/summary-error{reason,message}` 与 `end{ok:false}`，历史保持原样、这一轮照常跑。压缩是尽力而为；因为 housekeeping 失败就不让人说话是更坏的失败。
- **为什么只在轮次边界**：步内重建历史会把一个还在飞的工具调用丢掉（调用在旧历史里，结果在新历史里没有对应的 call）。所以一轮里长出来的内容，在下一轮开头被压缩。
- **测试**：`crates/agent/tests/compact_auto.rs` 4 条 —— 长历史真的被压掉（日志里有三事件、第二步请求里不再有 `OLD-MARKER-1` 而有摘要文字）、短历史一条事件都不写、阈值 0 完全不触发、摘要为空时记 `summary-error` 且原历史仍然发给模型。

### agent 能力补齐：ask_user（2026-11-23）

模型想问一句「迁移目标用哪个库」时，原来只能把问题写进正文然后结束回合，等人再说一句。现在它能开口。

- **走的是审批那条路，不新增事件类型**：请求写成 `approval/request`（payload 里 `kind: "question"`），答案沿 `approval/decision` 的 `note` 字段回来。一个问题与一次审批从循环的角度本来就是同一件事——轮次被一个人挡住了。另起一对事件要自带投影、路由、UI，换来的只是同一种阻塞的另一个名字。服务端的审批路由早就在写 `note`，所以这一项没改任何 HTTP 路由。
- **有没有人能答，决定工具存不存在**：`builtin::Options.asker = None` 时 `ask_user` 根本不在工具表里。CLI 宿主 `StdinAsker` 只在 stdin 是终端时装上；Web 宿主 `WebAsker` 把问题写进日志后轮询 decision，600 秒超时、取消即放弃。没有人能答却给出这个工具，等于给模型一个只会说谎的按钮。
- **空问题与空答案不是同一件事**：空问题直接 `bad arguments` 拒掉、不送达宿主；空答案是答案（返回 `the user answered without typing anything`），因为交给循环会把空输出换成 `(no output)`，等于替人编了一句话。宿主失败时带 `ask_unanswered` 码，错误文字就是宿主的原话（`no answer in 600s` / `the question was skipped` / `stdin closed`），模型只能对具体原因行动。
- **前端按工具名分支**：审批框看到 `ask_user` 就换成「代理在问你」，按钮是「回答 / 不回答」，备注框变成必填，空回答不许提交。协议层 `PendingApproval` 没有 `kind` 字段，所以判据是工具名而不是 payload 里的成员——读者不该为一个可选成员赌上界面。
- **真机**：假 provider 在 8899 上对第一轮请求回一个 `ask_user` 调用，浏览器里发出「请告诉我迁移该用哪个数据库」→ 对话框标题「代理在问你」，按钮「回答 / 不回答」，备注框标「回答（必填）」。空回答点「回答」被前端拦下（`请先写下回答，再提交。`），不产生网络请求。填 `postgres，读副本` 提交后对话框关闭，模型第二次请求里拿到的工具结果就是这句话；会话日志逐条为 `tool/call` → `approval/request{kind:"question"}` → `approval/decision{decision:"allow",note:"postgres，读副本"}` → `tool/result{ok:true,output:"postgres，读副本",meta.durationMs:1815}`。另一轮点「不回答」→ `approval/decision{decision:"deny"}`（无 note）→ `tool/result{ok:false,code:"ask_unanswered",output:"ask_user: the user did not answer"}`，回合照常结束。12 条浏览器断言 + 11 条（拒绝路径）全 PASS；截图 `D:\tmp-shots\shell\ask-01-dialog.png`、`ask-02-empty-answer.png`、`ask-03-answered.png`、`ask-04-denied.png`。
- **测试**：`crates/tool/src/builtin/session/ask.rs` 4 条单测（答案原样、空答案仍成功、失败带码、空问题不送达）；`crates/tool/src/lib.rs` 1 条（没有 asker 就没有这个工具，有 asker 时经 `Executor` 真跑一次拿到答案）；`crates/tool/src/safety/policy.rs` 2 条断言（read-only/workspace-write 都允许）；`crates/session/tests/session_tests.rs` 1 条（`note` 经 `poll_full` 回读，缺省是 `None` 而不是空串）；`ApprovalDialog.test.tsx` 2 条（问题措辞、空回答被拦）。
### agent 能力的真机证据（2026-11-23）

ask_user 是唯一能从界面看到的，其余五项的行为都发生在循环内部，所以真机不是在浏览器里截图，而是让假 provider 逼真地制造场景，再读会话日志与 provider 实际收到的请求体。

- **并行（①）**：假 provider 一次回三个同参 `web_fetch`（都指向本地一个睡 2 秒的端点）。日志里三条 `tool/call` 落在 14 ms 内（ts 391605/391614/391619），三条 `tool/result` 也在 16 ms 内返回（493633/493641/493649），每条 `meta.durationMs` 都是 2005。串行执行会是约 6 秒、结果彼此相隔 2 秒——这里整体只花了 2 秒。
- **重复提醒（②）**：同一个断言场景里第三次同参调用的工具消息末尾出现了 `[reminder] this is identical call #3 to \`web_fetch\` since the last user message…`（在 provider 收到的第 6 个请求体里逐字读到）。会话日志里 `[reminder]` 出现 0 次——提醒是模型侧推导，不进持久记录。
- **spill（④）**：让模型 `fs_grep` 一个 1.3 MB 的文件。日志里 `tool/result` 的 `output` 只有 4 319 字节，带 `[spilled] this tool returned 65570 bytes…` 与 `.agent-evolution/spill/call_grep_1-1795391493755.txt`；磁盘上那个文件 65 570 字节。**这一步抓到一个真缺陷**：阈值原本是 128 KiB，而内置工具自己就先把输出砍到 64 KiB（`truncate::DEFAULT_MAX_BYTES`），所以第一次跑（阈值 128 KiB）时 1.3 MB 的输出一次都没落盘，被截断丢掉了。修法是把 `DEFAULT_SPILL_BYTES` 降到 32 KiB，并加一条防回归测试断言「阈值必须低于截断线」——高过它的阈值是死代码，因为要救的字节早就被工具自己扔了。
- **自动压缩（⑤）**：假 provider 每轮回 180 KB 正文（带 `MARK-<n>` 前缀），用 `POST /api/sessions/{id}/messages` 连发 6 轮。第 4 轮开始时日志出现 `compaction/start{from:1,to:19}` → `compaction/summary{summary:"SUMMARY-MARK: earlier turns collapsed into one record."}` → `compaction/end{ok:true}`；provider 收到的请求体从第 3 轮的 378 596 字节（含 `MARK-1`）降到第 5 轮的 18 473 字节，且不再含 `MARK-1`/`MARK-2`、只含摘要文字。摘要请求确实带 `Summarize the transcript below` 那句固定指令。
- **每工具预算（③）**：没有真机。`fs_grep` 的 30 秒、`fs_glob` 的 20 秒预算要在真机上耗尽，需要一个几十万文件的目录，代价与收益不成比例；这一项的证据是 8 条单测（含「声明预算的工具真的读到截止时刻」「shell 的外层预算压过 timeout_ms 并写进 meta」）与 `cargo test -p agent-evolution-tool` 112 passed，如实标注为「仅单测」。
- **环境注记**：`POST /messages` 需要三样东西才通——`Authorization: Bearer <token>`、`X-Agent-Evolution-Protocol: 1`、以及同源的 `Origin`（缺 protocol 报 `protocol_required`，缺 Origin 报 `forbidden: missing or foreign Origin header`）；另外 `Invoke-WebRequest` 走系统代理会连不上 localhost，要用 node 的 `fetch` 或 `-Proxy $null`。

### agent 能力补齐：批次结算、batch 与计划模式（2026-11-23）

这三项补的是「一次工具步骤里的控制权」，彼此咬合：结算决定这一轮还能不能继续，batch 决定模型能不能一口气说清一串调用，计划模式决定这一轮准不准写。

- **批次结算**：工具结果 `meta.conclude == true`（`crates/agent/src/context/payload.rs` 的 `CONCLUDE_META`）就宣告整轮结束，同一步里排在后面的调用逐条写成 `tool/result`：`is_error: true`、`code: "skipped"`、`output` 说明是前面哪一条结算了这一轮。没跑不是失败，所以靠 code 区分而不是靠 `is_error`。取消走同一条写结果的路径（`CODE_CANCELLED`）——以前那条路径直接 `return Err`，会把后面的结果丢在日志外，留下有 call 没 result 的孤儿。结果槽位是 `Vec<Option<Result>>`，收尾仍为空就 `Refused`：按构造不可达，但拒绝比编造一条结果好。
- **batch 工具**：在**执行器里**展开（`crates/tool/src/execution/batch.rs` + `Executor::expand_batch`），不是注册表里的普通工具。注册表里的工具拿不到执行器，要拿就形成 `Registry → Tool → Registry` 的环；让执行器自己展开，环不存在，而且「每条子调用走同一道门」是结构上成立的：策略、审批、预算、spill 全都照常生效。上限 20 条（`ExecutorOptions::batch_max`，0 表示不提供），嵌套 `batch` 直接拒，子调用串行——它们会触发审批，而一个人只能按顺序回答。
- **计划模式**：`Options::plan_mode` 是 `Arc<AtomicBool>`（HTTP 线程翻开关、执行线程读），**故意不落日志**：重启回到普通模式，丢一把没执行的锁比显示一把没人执行的锁诚实。开启的回合里 `step` 只广告 `PLAN_TOOLS` 那 7 个读取工具，并临时追加一条 `PLAN_BRIEF` system 消息（不落盘）；`run_tools` 对白名单外的调用不执行，直接写一条 `plan_read_only` 的 `tool/result`。白名单用名字而不是能力查询，没列上的一律拒，失败方向是「不写」；`batch` 故意不在里面，因为它能藏嵌套写。
- **开关随消息走**：`PostMessageRequest.plan` → `TurnContext.plan` → 宿主 `set_plan_mode`。不做成「单独一条开关路由」的原因是服务端的 runner 只在回合运行期间存在（`shared.runners` 进来又删掉），没有常驻对象可寻；做成每轮设置也顺手解决了一个更难的问题——只读模式不会莫名其妙地延续到下一条消息。前端是 composer 工具条上的「计划模式」胶囊（`aria-pressed`），只在这一条消息上生效。
- **测试**：`crates/agent/tests/batch_settle.rs` 3 条（结算停住同批、取消后三条结果齐全且第三条 `cancelled`、普通批次不受影响）；`crates/agent/tests/plan_mode.rs` 3 条（写工具不广告也不执行、同一回合不开就照旧写、`PLAN_BRIEF` 不进日志）；`crates/tool/src/lib.rs` 6 条 batch 用例（两条跑通带行头、未接线时工具不存在、spec 只在确有工具时出现、三种畸形参数、嵌套拒、一条失败不牵连其他）；`crates/server/tests/server_features.rs` 1 条（`plan:true` 到达 runner，省略即 false）；`web/src/components/session/Composer.test.tsx` 1 条（胶囊默认关、按下后发送带 `plan:true`）。
- **顺带修掉的脆弱点**：两处测试用「工具条里第一个 `type=button`」找停止按钮，计划模式胶囊加进来后它们找到了别人。停止按钮现在有 `composer-stop` 类名，测试按类名找——按位置找的选择器，只要工具条里多一个按钮就会以看不懂的方式红。
- **真机（2026-11-23，Edge headless + CDP，端口 8818，假 provider 8902）**：11 条断言全 PASS。计划模式打开后这一回合的 `request/header` 只广告 5 个工具 `['fs_glob','fs_grep','fs_read','read_image','web_fetch']`（`web_search` 在本进程没配置），模型硬发的 `fs_write` 被写成 `tool/result`：`ok:false`、`code:"plan_read_only"`、`output:"plan mode: fs_write was not run. This turn may only observe (fs_read, fs_glob, fs_grep, read_image, web_fetch, web_search); write tools are refused until the session leaves plan mode."`，磁盘上 `out.txt` 不存在；关掉胶囊再发，`request/header` 回到 16 个工具，一条 `batch` 调用的 `tool/result` 是 `meta.batchCalls=2`、输出 `--- calls[0]: fs_read (ok=true)\nalpha` 与 `--- calls[1]: fs_read (ok=true)\nb…`。截图 `D:\tmp-shots\shell\plan-01-armed.png`、`plan-02-refused.png`、`plan-03-batch.png`。**如实说明**：`meta.conclude` 目前没有任何内置工具会产生（`goal_end` 之类没接），所以结算这条只有 3 条集成测试，没有真机挂点；另记一个渲染事实——工具输出按 markdown 渲染，相邻两行的 `fs_read` 里的下划线会被当成强调配对吃掉，界面读数要按去下划线后的文本比对。

### agent 能力补齐：斜杠命令与权限预设（2026-11-23；2026-12-12 改为会话内三档）

这两件是同一类东西：界面上的动作，而不是模型的动作。斜杠命令先做了；权限预设当时故意不做，后改为只影响当前会话的三档预设（全局默认仍由启动参数决定）。

- **斜杠命令**：`web/src/state/composer/slash.ts` 的 `runSlash(text, plan)` 返回 `{ handled, plan?, message? }`。`/plan` 翻转这条消息的计划模式，`/help` 把命令列在工具条的提示位，未知命令**拒发**并提示「要以斜杠开头的消息原样发出，前面加一个空格」——拒掉一条命令的写法，不等于把那句话吞掉。
- **命令只活在浏览器里**：`Composer` 在空文本检查之后、附件之前就把它截住了，一次网络请求都没有；这也解释了两条顺序为什么不能换——命令没有附带文件这回事，先挡在门外附件才不会被静默丢掉。
- **为什么不给界面放宽审批**：`--approve` 只有 `web`/`never`/`always` 三种，是操作者启动时签的字。界面上出现一个能把 `never` 改成 `always` 的按钮，等于把签字交给它本要防的那个人；这和本树拒绝做交互式终端是同一条理由。
- **只可能做「更严」那一侧**：让这一条消息每次都问。它要跨 protocol、server、wiring、policy 四层，而效果与计划模式重叠（写工具已经被拿掉了），所以只记下做法，不做。
- **测试**：`web/src/state/composer/slash.test.ts` 6 条；`web/src/components/session/Composer.test.tsx` 新增 3 条（`/plan` 翻转且不发、`/help` 落在提示位、未知命令拒发且前导空格后原样发出）——该文件 20 条全绿。

### 能力验证：两轮真任务（2026-11-23）

界面的门禁只能证明「不崩」，证不了「能干活」。所以拿真模型跑了两轮真任务：树外一个独立小 crate（`duration_probe`），任务是修一个故意写坏的 `parse_duration`——`s` 当成毫秒、不认 `ms`、`m` 只乘 60，集成测试文件 `duration.rs` 里四条测试红着。

| | 第一轮（照着红测试修） | 第二轮（加 `h` 单位 + 自己写测试） |
| --- | --- | --- |
| 模型调用 / 工具调用 | 11 / 12 | 6 / 5 |
| 输入 token | 4442 → 7554 | 7861 → 9317 |
| 用时 | 约 25–40 秒 | 约 30 秒 |
| 结果 | 改 9 行，5 passed | 改 27 行，7 passed（新增 2 条） |

- **接入点**：本机 magpie 网关（OpenAI 兼容，`/v1/models` 与 `/v1/chat/completions`），模型 `auto/deepseek-v4.1-flash`。这次官方端点用不上：凭据文件里 `DEEPSEEK_API_KEY` 与 dashscope 的 `QWEN_API_KEY` 实测都 401。
- **怎么发**：`POST /api/sessions/{id}/messages`，四个头缺一不可——`Authorization: Bearer <token>`、`X-Agent-Evolution-Protocol: 1`、`Origin`（必须与 `--addr` 一致）、`Idempotency-Key`（唯一值）。缺了分别回 400 `protocol_required`、403、428 `precondition_required`；成功是 202 加一个 `seq`。命令行里带中文 body 要用 `curl.exe --data-binary @file.json`，`Invoke-WebRequest` 那条路这次只回空 status（没查到底，绕过去了）。
- **第一轮它做对的细节**：`strip_suffix` 先剥 `ms` 再 `s` 再 `m`——顺序错了会把 `500ms` 读成 500 秒；换算是 `checked_mul`。
- **第二轮它做对的细节**：`overflow_is_none` 写得有分寸——`u64::MAX` 毫秒本身合法要 `Some`，换更大单位才 `None`，还补了「数字大到连 parse 都失败」。而且它主动说明「溢出路径上一轮就已经是 `checked_mul`，这条需求其实是补测试锁住已有行为」；源码我核过，说得对。
- **它做对的一件小事**：这台机器 `rustup` 没有默认 toolchain，裸 `cargo test` 报 `could not choose a version of cargo to run, because one was not specified explicitly, and no default is configured.`。它改用 `cargo +stable` 跑通，并且**拒绝**替我们执行 `rustup default stable`（理由是那会改用户级配置）。发现环境问题、绕过去、说清楚、不擅自动用户配置——这四件事一起做对，比修好那个函数更值钱。
- **复核**：两轮的 `cargo test` 我自己在探针仓库里重跑过（5 passed / 7 passed）；`git diff --stat` 只有 `src/lib.rs` 与集成测试文件 `duration.rs` 两个文件，没有顺手改别的。会话日志与探针仓库都留在树外（`agent-evolution-agent-home` 与探针目录），没进这棵树。

这件事改变了两处旧说法：`README.md` 的「真正的限制」与下面「真实限制」里那条「移植期间没有对示例端点发过真实请求」。现在补了例外，但**没有**变成「端到端验过 HTTPS」——两轮走的都是本机 `http://127.0.0.1`，TLS 与根证书那条路径仍然只对着脚本化服务器验证过。
## 刻意没造的东西

这些是决策，不是待办。关掉其中一条会改变这个产物声称什么，所以每条都需要自己的 ADR，而不是一个安静的提交。

- **Office 的渲染**（打开、排版、打印）。原生 `agent-evolution office` 已做 DOCX/XLSX 读写与 PPTX 标题/要点读写；渲染和格式转换仍不是它的事，转换依赖 LibreOffice。
- **[09-platform-tier.md](09-platform-tier.md) §6 里的非目标**：浏览器内终端复用器、ACP agent 协议、Office 的*渲染*、图像生成模型，以及任何 DSH/DS 服务器依赖。这里的"终端复用器"指的是全屏 xterm 那种东西，它仍然没有；有的是一条行式命令通路（上一节最后一条），两者不是同一件东西。这棵树按设计是进程内 Rust。桌面壳曾在这张清单上，后来按需造了出来；它打开的编辑器现在也能保存，因为一次保存走的是 `PUT /api/sessions/{id}/file`——带 `expectedSha256`、落一条 `file/write` 事件并按只读会话、路径逃逸、过期摘要拒写——这是"一个人按键"的动作，不是模型的动作，所以它既不绕过策略也不绕过审批提示，而 `file/write` 事件正是让它可复核的东西。
- **DSH 实现方式的 `archive-admission`** 被替换成一条真正的 `session/archived` 事件，加上在新工作进来的两道门口做的检查（[agent-gaps.md](agent-gaps.md) 解释了为什么这里没有否决面）。

## 真实限制 —— 这个构建不做的声称

- `.github/workflows/release.yml` 里的 `gh release create` **从未执行过**。从本机做的跨目标构建是编译检查；CI 用原生 runner。
- 比 CI 的 ubuntu 镜像更老的内核、比 runner 更老的 macOS 版本，都没有测。
- ETXTBSY 的 spawn 重试只在 CI 的 ubuntu 上验证过。Windows 与 macOS 走的是直通分支，所以本地门禁绿只证明"没有回归"，不证明"重试有效"。
- `scripts/sync.cjs` 依赖 API 的元数据能精确复现一个提交对象。如果 GitHub 改了那个格式，它会 fail closed（不移动分支），需要的是新的候选格式，不是手改 SHA。
- 移植期间没有对示例模型端点做过真实请求；provider 是对着脚本化的本地服务器演练的（完整清单见 [../README.md](../README.md) 的 "Real limits"）。2026-11-23 有了一个例外：两轮真模型任务走本机 OpenAI 兼容网关的 `http://127.0.0.1`，模型是真的，但 TLS 与根证书那一段仍然没被真实端点验证过（见下文「能力验证」）。2026-11-30 又用同一网关跑通 Anthropic Messages、Gemini 与 OpenAI Responses 三条线（工具调用、usage、缓存读数与首 token 都在真实回合里出现），四条线仍全部走明文 loopback。
- **`web/src/api/core/protocol.ts` 不再是生成的。** 它镜像 `crates/protocol/src/protocol.rs`，两者必须在同一个提交里改；过去生成它的 Go 生成器没有跟过来。两份冻结文档（[contracts/m6-surface.md](contracts/m6-surface.md) 与 [contracts/api.md](contracts/api.md) §1）里仍然写着 `go run ./scripts/gen-protocol`，因为它们描述的是 Go oracle，而它们正是对着它冻结的；那些不是给本树的指令。

## 已经吃掉过某人几个小时的坑

第一次动手改东西之前先读这些。每一条都是真实事故，不是抽象警告。

1. **永远不要用 PowerShell 字符串插值去构造 Rust 或 Markdown 字符串。** 那里反引号和反斜杠是转义符，而且损伤是静默的：一个孤立的 CR、BEL（`0x07`）或 FF（`0x0C`）曾经落进 `agent.rs` 和 `cli/lib.rs` 的注释里，还活过了 fmt、clippy 和 review，因为 `clippy` 不检查那些字节。用编辑器工具或脚本文件。怀疑就查：`Select-String -Pattern '[\x00-\x08\x0b\x0c\x0e-\x1f]' -Path crates -Recurse`。
2. **Linux 上的 `ETXTBSY`。** 只要有*任何*进程以写方式打开着文件，`exec` 就会被拒，而兄弟线程的 `fork` 会在 `exec` 之前的那一瞬继承写者的描述符。`crates/plugin/src/host/connection.rs` 里的 `spawn_retrying_busy` 会重试一秒。同样的形状会出现在任何"刚写完二进制就立刻运行"的地方。
3. **不是 bug 的并行测试抖动。** `agent-evolution-mcp --test http` 与 `agent-evolution-ws --lib` 在 `check.ps1` 里可能失败（端口竞争），单独跑就过。在"修"它们之前先重跑。靠放松断言来修抖动，就是真实回归混进来的方式。
4. **`Event::new` 会把 `seq = 0` 留下来。** 你手写的日志必须自己给密集的 `seq`、32 位十六进制的 `id` 和毫秒级 `ts`，否则读取器会报 `not dense`，测试看起来像"记录从来没被写下来"。
5. **`Config::load` 不调用 `validate`。** 负值与自相矛盾的测试必须显式调 `cfg.validate()`。
6. **挪动这棵树可能毁掉 `.git`。** 当 shell 的 cwd 在源目录里面时，`Move-Item` 会退化成半途而废的复制；删掉那份副本把 `.git` 一起带走了，83 个本地提交只好从远端重建。先把 cwd 挪出去，再比较文件数和抽样哈希，并单独检查 `.git`。
7. **改名让文档一致了，文件有时没有。** 当 `forge` 变成 `agent-evolution` 时，正文里的引用被重写了，但某个文件名没有，于是索引指向 `dsh-vs-agent-evolution.md` 而文件还叫 `dsh-vs-forge.md`。如果你要改名，改完之后把两种拼写都 grep 一遍。
8. **`cargo fmt` 会重排你正要改的那个测试。** 格式化之后把文件读回来，再拿某一行精确文本去锚定编辑。
9. **一条 CSS 规则和一个 `className` 对不上时，失败是静默的。** 工具卡片的头是 `className="tool-head"`，而样式表定义的是 `.tool-card-head`；`.tool-callid` 对的是 JSX 里的 `tool-call-id`。没有任何报错，`gap` 就是不生效，渲染出来是 `fs_writecall_smoke_1`。不抛异常的布局 bug 靠看截图找，不是靠读那两个文件。
10. **flex item 不会缩到比它最长的单词更窄。** `.session-head` 在一个 flex 行里，默认 `min-width: auto`，于是一条长错误消息把整个文档撑得比窗口还宽，把 agent 面板挤出了屏幕。修法是在会变大的那个 item 上加 `min-width: 0` 加 `overflow: hidden`；CSS 审查找不到这个，按真实窗口尺寸截一张图才找得到。
11. **WebView2 窗口必须在跑事件循环的那个线程上创建。** 从 worker 线程建出来的窗口会把页面完全加载好——`#root` 有 7,819 字节的 markup、267 条 CSS 规则、空的错误列表，全是透过调试端口读到的——然后永远画纯黑。在主线程之外等一个子进程是可以的；在那里创建窗口不行，所以 `apps/desktop` 用 `run_on_main_thread` 跳回来。
12. **一张截图可能与错的那一层一致。** 同一个页面在 headless Edge 里渲染正常，而桌面窗口是黑的，这曾经说明"UI 没问题"；反过来那个坑是读到一个空 DOM 就去怪浏览器。当图和 API 不一致时，先查页面本身（`--remote-debugging-port` 加 `Runtime.evaluate`），再动任何一边。
13. **你没法通过 DevTools 协议往 Monaco 里打字。** Monaco 0.54 监听的是 `textarea.ime-text-area`，而 Chrome 146+ 把文本走 `EditContext`，所以 `Input.insertText` 和带 `text` 的 `Input.dispatchKeyEvent` 都会报成功却什么都不插入。要导入页面已经加载的那个 bundle——`await import('/assets/monacoSetup-*.js')` 命中模块缓存并返回同一个单例——然后调 `monaco.editor.getEditors()[0].setValue` 来走真正的 change handler。`window.monaco` 是 `undefined`；bundle 不发布全局变量。

## 先做的三件事

1. `pwsh -NoProfile -File .\check.ps1` —— 如果它不是 `check: ok`，停下来先把环境修好，再读任何代码。
2. `.\bin\agent-evolution.exe doctor` 与 `.\bin\agent-evolution.exe web --addr 127.0.0.1:8811` —— UI 是看日志、投影和工具是否一致的最快办法。token 打印在 **stderr** 上。
3. 规划任何东西之前先读 [agent-gaps.md](agent-gaps.md)。它是"DSH 有而本树没有"的账本，每项旁边带着代价，而且是那份对比唯一的书面出处。

## 交回去

这棵树期待的形态，来自 [../AGENTS.md](../AGENTS.md)：报 `done`（文件 + 行数）、`evidence`（命令与输出尾段）、`open`（什么没做、为什么）、`risk`（什么可能咬到下一个接手的人）。你没跑过的门禁不是通过了的门禁。
