# 问题记录：目录引导点残留/被合并进段落，普通编号段落被误判为列表

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-606 修复。

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2，Layout IR 段落合并与 EPUB 写出。
- **操作步骤**：对含 `Chapter 4 ........ 56`、`Chapter 3 ········ 45`、`Appendix A -------- 99` 的混合页面运行段落合并；对无悬挂缩进的单条编号普通段落运行列表检测。
- **预期结果**：目录行独立成为 `TocEntry`，标题与页码左右两栏对齐且不含引导点；只有明确列表标记且存在悬挂缩进续行或多个列表项的才进入 `<ul>/<ol>`。
- **实际结果**：修复前仅在整页被判定为 TOC 页时解析目录，混合页中的目录行会并入长段落；任意以 `1.` 开头的单行/普通段落都会成为 `List`。

## 根因
- **核心原因**：`ParagraphMerger::merge` 的目录解析只在 `is_toc_page` 整页分支执行；列表分支只要 `parse_list_line` 命中即推送 `MergedKind::List`，没有检查悬挂缩进或列表项数量；`epub_writer` 直接输出逐条 `title/page_label`，未净化可能残留的引导点。
- **代码定位**：`crates/layout-ir/src/paragraph.rs` 的 `merge` / `parse_toc_line`；`crates/core-pipeline/src/epub_writer.rs` 的 `ContentBlock::TocEntry` 分支。

## 修复
- **修改方案**：在普通行循环中优先识别 `parse_toc_line` 并独立生成 `TocEntry`，同时关闭当前段落避免粘连；列表生成条件收紧为“存在悬挂缩进续行”或“连续 >=2 个同类型列表项”；EPUB 写出前通过 `strip_toc_leaders` 清除 `.`/`·`/`-`/`…` 引导点串。
- **代码变更**：`paragraph.rs` 增加混合页 TOC 处理与列表形态门控；`epub_writer.rs` 增加 `strip_toc_leaders` 并用于标题/页码。
- **边界处理**：尚无悬挂缩进的单条编号正文回退为普通段落；两条及以上编号条目、带悬挂续行的条目仍正常识别；页码保持纯标签输出。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 全部通过；新增目录混合页引导点测试与单条编号段落防列表测试。
- **手动验证场景**：目录页 `····`/`----` 输出为 `toc-title` + `toc-page` 两栏，不出现引导点。
