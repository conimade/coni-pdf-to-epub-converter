# 问题记录：字号启发式把图表注与短句误识别为 EPUB 目录标题

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-603 修复。

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2，Layout IR 语义重建。
- **操作步骤**：对含大字号图注（`Figure 1...`、`Table 2...`、`图 3...`）的页面运行 `reconstruct_pages` 并统计 `SemanticBlock::Heading`。
- **预期结果**：PDF 原生书签（>=3 条有效条目）应作为目录与分章的唯一权威来源；无书签时才允许收紧后的字号兜底，且图注不得成为标题。
- **实际结果**：修复前 4 条 Heading 中 3 条为图表注，EPUB `nav.xhtml` 与 PDF 侧边栏目录不一致。

## 根因
- **核心原因**：`reconstruct_pages` 未接入 PDF 原生书签；`ParagraphMerger` 无条件使用 `TypographyProfiler::heading_level`（仅按字号/加粗阈值），没有图注前缀、字符数、终结标点与单行独立约束；`ast_to_book_document` 仅按单一 `split_level` 分章，无法保留书签多级目录层级。
- **代码定位**：`crates/layout-ir/src/semantic.rs`（`reconstruct_pages` / `map_to_ast`）、`crates/layout-ir/src/paragraph.rs`（`ParagraphMerger`）、`crates/core-pipeline/src/layout_bridge.rs`（`ast_to_book_document`）。

## 修复
- **修改方案**：新增 `reconstruct_pages_with_bookmarks`，当有效书签 >=3 时关闭标题启发式并在对应 `page_index` 页首按原 `level` 插入 `SemanticBlock::Heading`；分章桥接在书签权威模式下为每条标题创建章节，使 `nav.xhtml` 层级与书签一致。无书签时启用收紧规则：单行独立成块、字符数 `2..=60`、不以 `, . ， 。` 结尾、非 `Figure/Table/图/表` 开头，并排除相邻同字号行组成的多行标题。
- **代码变更**：`paragraph.rs` 增加 `heading_inference` 开关与 `is_valid_fallback_heading_text` / `is_standalone_heading_line`；`semantic.rs` 增加 `valid_bookmarks` / `has_authoritative_bookmarks`、书签 Heading 注入；`pipeline.rs` 将 `extract_bookmarks` 传入重建流程并写入 `combined_ast.bookmarks`；`layout_bridge.rs` 在书签模式下逐标题分章。
- **边界处理**：书签标题为空、层级不在 `1..=4` 或页码越界时被过滤；书签不足 3 条时继续走兜底模式。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 全部通过；诊断摘要中图注标题从 3 条降为 0 条。
- **手动验证场景**：带书签 PDF 的 `--dump-layout-ir` JSON 输出 `bookmarks` 数组；EPUB `nav.xhtml` 使用书签标题与层级。
