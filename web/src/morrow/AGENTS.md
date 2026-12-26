# morrow/ —— 先读 README.md

这是 `#/morrow` 的派生预览壳，不是生产会话页；完整目录和边界在 `README.md`。

三条硬规矩：

1. `morrow/` 根下只放 `LICENSE`、`README.md`、`AGENTS.md` 和 7 个功能目录；不再新增散落的 `.tsx`/`.ts`/`.css`。
2. 新组件先选目录：入口/壳进 `shell/`，对话进 `conversation/`，项目与文件进 `workspace/`，目标/团队/能力进 `work/`，记忆/定时进 `memory/`，交付进 `delivery/`，共享类型/图标/字体/适配器进 `shared/`。
3. 面板只收 props；真实数据由 `shared/agentAdapter.ts` 折成 `MorrowShellModel`。测试和 CSS 跟着源文件走，`shell/morrow.css` 是唯一样式汇总入口。

派生文件头的 MIT 指向改成 `See ../LICENSE.`；不要删掉出处。

## `shell/MorrowHostShell` 状态所有权

`MorrowHostShell.tsx` 只保留编排与渲染，以下切片各自拥有状态/交互，并通过 props 或回调接回壳：

- `hostLayoutState.ts`：布局初始值、同步 ref、`localStorage` 持久化和首次 Coding 预设切换；写布局只走 `commitLayout`。
- `hostViewportState.ts` / `hostEnvironment.ts`：视口、紧凑模式、浏览器存储与首屏布局输入。
- `hostWorkspaceApi.ts`：`window.workspaceHost` 公开门面（工厂 + 挂载生命周期），脚本命令与 UI 共用同一组状态迁移。
- `hostResize.ts`：停靠栏与浮动窗的指针/键盘调整、瞬时提示和 document 监听器。
- `hostShellView.tsx`：面板内容、标签条、面板错误边界和面板菜单，全部是纯展示 + 回调，不持有布局状态。
- 新增面板/交互时优先落到上述归属文件；不要重新把布局存储、尺寸监听或面板渲染堆回 `MorrowHostShell.tsx`。
