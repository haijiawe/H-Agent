# 34 技能发现与附件清单：general 的 skill 常驻、有界递归与技能目录（ADR）

**状态：已接受（2026-12-20）。**

把两份产品技能（产品经理、PRCSS 产品设计流程）落位到 H-Agent 时，遇到三个让默认
`general` 会话用不上技能内容的问题：`general` 的 `core` 不含 `skill`，技能名只在原生工具
目录里以约 120 字符截断的描述出现；`Skill.files` 只列同级文件，`references/methods/`
这类附件对模型不可见；加载技能只返回正文，不告诉模型技能目录在哪里，技能附带的脚本无法
按绝对路径调用。

## 1. 决定

- **`general` 的 `core` 常驻 `skill`。** `workbenches/general/WORKBENCH.md` 的 `core` 加
  `skill`，正文加一句"已安装技能列在 `skill` 工具描述里，任务对得上就先加载"。`core` 允许
  写本回合未必注册的名字（`web_search` 早已如此）：没有安装技能时 `skill` 不注册，
  `SearchingRunner` 忽略匹配不到的 `core` 名，工作台照常构建。`coding` 与 `writing` 的
  `core` 不动。
- **`h-agent-skill` 有界递归列文件。** `list_files` 走进子目录，输出用 `/` 连接的相对路径
  并排序；一条路径最多 4 段（`a/b/c/file.md`），一个技能最多列 200 个文件，超出截断并写进
  `Set.warnings`；隐藏项（以 `.` 开头）、指向目录的符号链接与坏链接跳过；子目录读不了只丢
  该子目录的文件；根 `SKILL.md` 仍排除。`Skill.files` 字段形状不变（仍是字符串数组），
  `skills[].files` 的 CLI JSON 值从同级文件名变成相对路径。
- **加载结果带技能目录与文件清单。** `skill` 工具在正文后附 `Skill directory: <dir>`
  （内置技能没有目录，不附）与 `Files in this skill's directory: a.md, references/guide.md`；
  `meta.dir` 记目录、`meta.files` 记文件数；`file` 指向子目录时，错误信息只列该目录下的
  文件。schema 与工具描述的 `file` 说明改为相对路径示例 `references/guide.md`。
- **不做的事。** 不做无界递归（技能目录可能是一整棵代码仓库）；不把附件正文预读进上下文
  （仍按需 `file` 读取）；不往系统提示另加一份技能名册（`skill` 的工具描述已经是名册，且
  受 `MAX_SKILLS_IN_DESCRIPTION` 约束）。

## 2. 影响面与兼容性

- 文档：`docs/manual/using.md` §5.5 与 §5.8、`crates/skill/README.md`。
- 代码：`crates/skill/src/scanner/mod.rs`、`crates/runtime/src/wiring/skills.rs` 与
  `mod.rs`（schema 描述）、`workbenches/general/WORKBENCH.md`、`crates/workbench/src/lib.rs`。
- 测试：`crates/skill` 新增嵌套与深度上限、条数上限与告警、不可读子目录、隐藏项跳过；
  `crates/skill/tests/fixtures/testdata/scan.golden` 不变（fixture 没有更深层的文件）；
  `crates/runtime` 新增 `general` 在装/没装技能两种情况下对 `skill` 的广告行为，以及加载
  结果的目录行、嵌套文件行与子目录读法；`crates/workbench` 的 general 清单断言加上 `skill`。
- 行为变化：`skills[].files` 可能出现带 `/` 的嵌套路径；扫描告警多出超过 200 个文件的一条；
  模型看到的技能加载结果多出目录行。回滚点是提交本身，没有数据迁移。