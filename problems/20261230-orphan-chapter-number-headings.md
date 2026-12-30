# 问题记录：导航目录中出现独立章节编号条目（如 `10`、`11`、`12`）

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-701 修复

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2.1，Layout IR 语义映射与 EPUB 导航生成。
- **操作步骤**：转换包含原生 PDF 书签（或字号推断标题）的真实技术书，例如 *TCP-IP Architecture, Design and Implementation in Linux*。
- **预期结果**：同一页上的纯章节编号 `10` 与章标题 `TCP TIMERS` 合并为一条 `10 TCP TIMERS`。
- **实际结果**：导航目录中同时出现孤立的 `10` 与单独的 `TCP TIMERS` 条目。

## 根因
- **核心原因**：PDF 书签或标题推断把同一页的章节编号与章标题拆成两条相邻的 `Heading`，语义映射阶段原样输出，未按同页规则合并。
- **代码定位**：`crates/layout-ir/src/semantic.rs` 中的 `map_to_ast`（书签注入与 `Heading` 输出路径）。
- **诊断佐证**：构造同页 `("10", page=442)` 与 `("TCP TIMERS", page=442)` 书签后，原逻辑输出两条独立标题。

## 修复
- **修改方案**：新增纯章节编号识别（纯数字 1~3 位、罗马数字、`Chapter/Part N`、`第N章`），对书签列表和最终 `SemanticBlock` 列表分别执行相邻同页合并：文本拼接为 `"{编号} {标题}"`，层级取 `min(prev.level, curr.level)`。
- **代码变更**：`semantic.rs` 新增 `is_pure_chapter_number`、`merge_bookmark_entries`、`merge_adjacent_chapter_number_headings`；`map_to_ast` 注入前合并书签，输出前合并标题块，并返回合并后的书签列表。
- **边界处理**：仅当页码相同且前一条为纯编号、后一条为非编号标题时合并；其他书签/标题保持不变，原始书签顺序与层级兼容既有回归测试。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 全部通过；`cargo clippy -j 1 --workspace --all-targets` 零警告。
- **手动验证场景**：
  1. 单元测试 `t701_isolated_chapter_number_bookmark_merges_with_same_page_title` 验证 `("10", page=442)` + `("TCP TIMERS", page=442)` 合并为 `"10 TCP TIMERS"`，层级取较小值。
  2. 既有原生书签权威目录测试与 EPUB 导航测试保持通过。
