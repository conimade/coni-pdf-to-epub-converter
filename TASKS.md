# coni-pdf-to-epub-converter V1.2.1 任务清单 (TASKS)

# coni-pdf-to-epub-converter V1.2.2 精准修复任务清单 (TASKS)

> **背景说明**：基于 V1.2.1 真实书籍（如 *TCP-IP Architecture, Design and Implementation in Linux*）转换对比测试，针对导航目录中孤立章节号拆分、无引导点印刷目录页页码错位及目录页不可点击三个问题进行定向修复。
> **执行规范**：按序逐项完成；每完成一项必须通过 `cargo test -j 1 --workspace` 与 `cargo clippy -j 1 --workspace --all-targets`，全部完成后归档至 `archives/v1.2.2-tasks-completed.md`。

---

## V1.2.2 定向修复任务

- [x] **T-701：合并同页孤立章节编号与章标题（修复目录中出现独立 `10`、`11`、`12` 条目）**
  - **目标**：修改 `crates/layout-ir/src/semantic.rs`（以及原生书签后处理逻辑），自动合并指向同一页码的“纯章节编号 + 章标题”连续条目。
  - **细节**：
    1. 遍历相邻的 `Heading` 列表（无论来自原生 PDF 书签还是字号推断），若 `prev.page_idx == curr.page_idx`，且 `prev.text` 匹配纯编号模式（如纯数字 `^\d{1,3}$`、罗马数字 `^[IVXLC]+$`，或 `^(Chapter|Part|第)\s*\d+\s*章?$`），而 `curr.text` 为非纯数字的标题文本；
    2. 将两者合并为单条 `Heading`（文本格式 `format!("{} {}", prev.text.trim(), curr.text.trim())`，层级取两者更高级别 `min(prev.level, curr.level)`），并移除多余的孤立编号条目。
  - **验收**：构造同页 `("10", page=442)` 与 `("TCP TIMERS", page=442)` 测试用例，合并输出为单条 `"10 TCP TIMERS"`，生成 EPUB 后左侧目录无孤立数字条目。

- [ ] **T-702：增强 `TocDetector` 支持无引导点印刷目录页识别与严格左右对齐（修复 `705 18.4.1 ...` 页码倒置）**
  - **目标**：修改 `crates/layout-ir/src/semantic.rs` 与 `crates/layout-ir/src/xycut.rs`，解决无 `....` 引导点的印刷目录页未被识别、且右侧页码因微弱 `y` 偏移跑到下一行开头的排序错误。
  - **细节**：
    1. **无引导点目录页判定**：单页内若存在 `>= 8` 行满足“左侧（`x0 < 0.75`）为可选章节号 + 标题文本，右侧（`x0 >= 0.75`）为右对齐数字或罗马数字页码，且两者水平间距 `gap >= 2.0 * font_size`、右侧页码 `x1` 右边界对齐标准差 `< 0.015`”，即使不含 `....` 引导点也判定为目录页。
    2. **严格按左区主键匹配右区页码**：在目录页提取 `TocEntry` 时，按水平坐标将元素分为左区（章节号与标题）和右区（页码），以左区每行的垂直中心 `cy` 为基准匹配最邻近的右区页码（`|cy_left - cy_right| < 0.6 * line_height`），强制保证输出顺序永远为 `title` 在左、`page_label` 在右，渲染为 `.toc-entry` 左右对齐表格行。
  - **验收**：无引导点目录页样本转换后全部生成规范 `.toc-entry` 行，右侧页码对齐且零出现页码跑到下一行行首的倒置现象。

- [ ] **T-703：印刷目录页条目关联章节跳转链接并补充 V1.2.2 回归测试**
  - **目标**：修改 `crates/core-pipeline/src/epub_writer.rs` 与 `crates/core-pipeline/tests/golden_layout.rs`，让书前印刷目录页支持点击跳转，并固化 V1.2.2 回归测试。
  - **细节**：
    1. 渲染 `SemanticBlock::TocEntry` 时，若 `target_chapter` 为空，尝试将 `TocEntry.title`（标准化去除前导章节号与空格后）与全书已生成的章节标题列表做精确/前缀匹配；命中后自动生成 `<a href="chapter_xxx.xhtml">` 链接。
    2. 在 `golden_layout.rs` 中新增 `T-701`（同页章节号合并）与 `T-702`（无引导点目录页防页码倒置）单元测试，运行全量测试与 Clippy 检查后归档本任务清单。
  - **验收**：`cargo test -j 1 --workspace` 与 `cargo clippy -j 1 --workspace --all-targets` 零警告通过，印刷目录页条目可点击跳转至对应章节。
