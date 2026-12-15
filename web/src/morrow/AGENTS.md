# morrow/ —— 先读 README.md

这是 `#/morrow` 的派生预览壳，不是生产会话页；完整目录和边界在 `README.md`。

三条硬规矩：

1. `morrow/` 根下只放 `LICENSE`、`README.md`、`AGENTS.md` 和 7 个功能目录；不再新增散落的 `.tsx`/`.ts`/`.css`。
2. 新组件先选目录：入口/壳进 `shell/`，对话进 `conversation/`，项目与文件进 `workspace/`，目标/团队/能力进 `work/`，记忆/定时进 `memory/`，交付进 `delivery/`，共享类型/图标/字体/适配器进 `shared/`。
3. 面板只收 props；真实数据由 `shared/haijiaweAdapter.ts` 折成 `MorrowShellModel`。测试和 CSS 跟着源文件走，`shell/morrow.css` 是唯一样式汇总入口。

派生文件头的 MIT 指向改成 `See ../LICENSE.`；不要删掉出处。
