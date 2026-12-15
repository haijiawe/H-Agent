# ADR-0006 —— SSH 远端工作区是一棵双方可写的共享树

- **状态：** 2026-11-29 用户选择 A，**已接受**。共享树探测已随 `4ff8bd3` 交付；本文记录这个选择的边界、操作者要满足的条件，以及为什么只读远端树被明确拒绝。远端文件系统代理由 [ADR-0007](20-adr-remote-filesystem.md) 另立；它只影响显式 `--ssh-fs` 的 `chat`/`web`，不改变本文的默认 `--ssh` 共享树契约。
- **决策人：** 用户。
- **取代：** 远端 shell 第一版里“共享挂载、克隆或同步”这句含糊的措辞。它把一次性的 clone 说成了可能通过的方案，但探测会失败；本文把“活的共享树”写成唯一契约。

## 1. 决定

SSH 远端模式（没有 `--ssh-fs` 时）只支持一种工作区拓扑：**本地工作区与 `--ssh-workspace` 是同一棵活树，并且两边都可写。** 显式的 `--ssh-fs` 是另一种拓扑：文件工具直接在远端写，不需要共享树；它由 ADR-0007 定义，本文其余部分描述默认模式。

HAIJIWE 不创建、不挂载、不同步这棵树。操作者用共享挂载（SMB/NFS/SSHFS 或 Docker bind）或一个**正在运行的双向同步**把它接起来。启动时（`verify --dry-run` 除外）HAIJIWE 在两边 `.haijiawe/` 各写一个一次性标记并互相读回；任一方向看不见、或远端不能写，都在第一轮/第一条命令之前退 `1`。

这里的“同一棵”是**同一时刻的同一份内容**，不是“有相同文件的一次性拷贝”。一次性 `git clone`、单向 `rsync`、或只在开会话前同步一次，都不满足；它们会在 agent 运行期间分叉，而 `fs_*` 仍然只写本地那一侧。

## 2. 为什么默认模式不是远端 FS 代理

在 ADR-0006 写下时，`fs_*`、`read_image`、`worktree` 和 `haijiawe web` 的文件面板仍然调用本地文件系统。如果只把其中一两个工具改成远端代理，另外几个仍是本地，那么一次会话里“模型读到的是远端、编辑器看到的是本地、`fs_write` 写回本地”会比现在的分叉更隐蔽。要做远端 FS，必须一次把整套文件工具换到一个工作区后端，并同时处理二进制、glob/grep、spill、图片和 Web 编辑器；那是另一个决定，不是远端 shell 的补丁。

ADR-0007 后来做了这个决定：`--ssh-fs` 把五个 `fs_*` 工具整体换成远端后端，并让 `read_image`、`environment`、`present`、`worktree` 与远端运行时可用时的 `browser_check` 走远端实现；`haijiawe web --ssh-fs` 的文件树、打开/保存/还原、diff、搜索、终端也走同一棵远端树，交付面板还能借它直接打开远端 `present` 的文件。显式 `--ssh-fs` 不要求共享树，但也不假装自己支持它。`--ssh-sandbox` 是独立的显式远端写/超时约束，默认模式仍以远端账户为边界。

## 3. 操作者怎么接这棵树

以下只是常见接法；HAIJIWE 不会替你执行其中任何一条。

- **Docker / 容器**：`docker run -v <本地绝对路径>:/workspace ...`，再把 SSH 端口映射出来，`--ssh-workspace /workspace`。这是本树真实验收用过的方式。
- **Linux / macOS**：用 SMB/NFS 挂载，或 `sshfs user@host:/srv/repo /local/repo`；挂载点必须可写。
- **Windows**：用 `net use` 挂 SMB，或用 SSHFS-Win 挂到盘符；Docker Desktop 的 bind mount 也可以。
- **双向同步**：`unison`、`rsync` 双向循环、Syncthing 等必须**持续运行**，并且冲突策略可解释；HAIJIWE 只负责探测，不负责替你解决冲突。

接好后先跑一次只读探测：

```text
haijiawe verify --workspace <本地目录> --sandbox full-access \
  --ssh <target> --ssh-workspace <远端绝对路径> \
  --remote-check
```

`--remote-check` 只做双向标记探测，不读环境清单、不启动命令；它通过不代表命令一定成功，但
失败一定意味着两边不是同一棵可写树。省略 `--remote-check` 的 `verify` 仍会在读清单之前做同一项
探测，然后继续跑声明的命令。

## 4. 只读远端树

**默认 `--ssh` 下不支持，并且明确拒绝。** 远端标记写不进去时，错误是：

```text
remote workspace is not writable: ...; --ssh needs a writable shared tree on both sides
because fs_* tools still write through the local tree; a read-only remote tree is unsupported
```

理由不是“探测想写东西”，而是默认模式的本地 `fs_*` 仍然会写本地树；如果远端是只读的，模型的一次 `fs_write` 会在本地成功、远端看不到，下一次 `shell` 又读到旧内容。当前默认远端模式只接受 `--sandbox full-access`；`--ssh-sandbox` 的写限制只覆盖 `shell`，不改变 `fs_*` 的远端后端，所以不能把“只读”当成一个安全承诺。

`--ssh-fs` 的五个文件工具直接写远端，不需要本地共享树；它的启动探测仍然要求远端 workspace 可写，所以只读远端树对它同样退 `1`。只读浏览应使用本地工作区；`--ssh-sandbox` 的 `workspace-write` 是命令级约束，不是只读远端树的替代品。不要用 `--ssh`/`--ssh-fs` 加一个只读挂载来假装它。

## 5. 这个决定买到什么，不买什么

**买到：**

- 一条命令和它的文件副作用在同一棵树上；`fs_*` 的本地写会立刻被远端 `shell` 看到。
- 树不对、远端只读、本地只读时在第一轮之前失败，而不是跑完一轮再解释。
- 操作者不需要学习新的 HAIJIWE 配置；挂载和 SSH 认证仍由操作系统与 `~/.ssh/config` 负责。

**不买：**

- 默认不是 remote sandbox：远端账户就是边界；`--ssh-sandbox` 是一个显式 opt-in，用远端 `bubblewrap` 把 `shell` 约束为 workspace-write 并加远端 `timeout`，探测失败就拒绝执行；它不隔离网络，也不管理浏览器终端（终端仍是远端账户边界）。没有这个旗标时，超时只结束本地 `ssh` 客户端。
- 不自动挂载、不自动同步、不检测挂载延迟或缓存一致性。共享挂载的语义由提供方决定。
- 不把一次性的 clone 或单向同步变成合法拓扑；它们会在探测时被拒绝。

## 6. 证据

- 真实 Docker + SSH：共享 `/workspace` 的 `verify` 通过 `1/1`、exit `0`；故意分离的 `/tmp/other` exit `1`；同一分离树加 `--dry-run` exit `0` 且不连接；从共享树跑真实 `chat` 回合 exit `0`。记录在当时的审计日志中（归档已移除）。
- `verify --remote-check` 的真实 Docker 复跑：共享 bind mount 的 JSON 与人类可读形态都 exit `0`；同一本地树配 `/tmp` exit `1`，错误是共享树失败而不是连接失败；工作区没有 environment 清单也仍能检查。记录在当时的审计日志中（归档已移除）。
- 只读远端分支由 `crates/cli/src/remote/remote.rs` 的 `a_read_only_remote_tree_is_refused_explicitly` 单测覆盖（模拟 write exit `7` + `read-only file system`）；没有在真实只读挂载上重跑。
- 全量门禁 `check.ps1 -Browser` 在 `4ff8bd3` 上为 `check: ok`（Rust 1913、Web 1070/112、浏览器 8 项）。
