# state/ —— 先读 README.md

这里放跨组件状态与投影，不放 JSX 面板。完整目录见 `README.md`。

四条硬规矩：

1. `state/` 根下只放 `README.md`、`AGENTS.md` 和 8 个功能目录；新文件先选目录，测试跟着源文件走。
2. `transcript/rows.ts` 是唯一的事件→行投影；聊天条目、快照、统计都从行派生，不另建第二套真相。
3. 派生数据只读日志/行；只有浏览器偏好才写 `localStorage`，键用 `h-agent.*`，坏数据必须回落默认。
4. store 的公开快照保持稳定；不要每次读取都返回新对象，否则 `useSyncExternalStore` 的读者会无意义重渲染。
