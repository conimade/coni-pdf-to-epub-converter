# 问题记录：印刷目录页条目无法点击跳转到对应章节

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-703 修复

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2.1，EPUB 3 输出。
- **操作步骤**：转换带书前印刷目录页的 PDF，生成的 EPUB 中印刷目录页条目仅显示为普通文本。
- **预期结果**：目录条目标题可点击并跳转到匹配的章节 XHTML 文件。
- **实际结果**：`SemanticBlock::TocEntry` 的 `target_chapter` 为 `None` 时直接渲染为纯文本，没有 `<a>` 链接。

## 根因
- **核心原因**：印刷目录页提取出的 `TocEntry` 没有与全书章节标题建立关联；`epub_writer` 渲染时只使用显式 `target_chapter`。
- **代码定位**：`crates/core-pipeline/src/epub_writer.rs` 的 `render_chapter_xhtml` / `ContentBlock::TocEntry` 渲染分支。
- **诊断佐证**：未设置 `target_chapter` 的目录条目输出不含 `<a href=...>`。

## 修复
- **修改方案**：渲染章节文档前收集全书章节标题（含章节标题与章节内 Heading）并标准化（去除引导点、前导章节编号、折叠大小写与空白）；对没有显式 `target_chapter` 的目录条目先做标准化精确匹配，再做前缀匹配并取最长公共前缀目标，命中后生成 `<a href="chapter-XXXX.xhtml">`。
- **代码变更**：`epub_writer.rs` 新增 `normalize_toc_match_title`、`chapter_link_targets`、`resolve_toc_link`，`render_chapter_xhtml` 接收全书章节列表并用于目录链接解析。
- **边界处理**：已有显式 `target_chapter` 保持原样；标准化后为空或不满足最短前缀长度时不生成链接；多个候选按最长公共前缀选择，避免误链。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 全部通过；`cargo clippy -j 1 --workspace --all-targets` 零警告。
- **手动验证场景**：
  1. `golden_v122_print_toc_entries_link_to_matching_chapter_files` 验证 `TCP TIMERS` 链接到 `chapter-0001.xhtml`、`Memory` 链接到 `chapter-0002.xhtml`。
  2. `golden_v122_t701_same_page_chapter_number_heading_is_merged` 与 `golden_v122_t702_leaderless_toc_entries_never_invert_page_numbers` 固化 V1.2.2 回归。
