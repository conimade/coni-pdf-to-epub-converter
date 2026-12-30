# 问题记录：无引导点印刷目录页未识别且右侧页码跑到下一行行首

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-702 修复

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2.1，Layout IR 的 XY-Cut 排序与目录页提取。
- **操作步骤**：转换书前印刷目录页，该页没有 `....` 引导点，标题在左、页码右对齐（如 `705 18.4.1 ...`）。
- **预期结果**：识别为目录页并输出规范 `TocEntry`，每行标题在左、页码在右。
- **实际结果**：目录页未被识别；右侧页码因微弱 `y` 偏移被排到下一行标题之前，形成页码倒置。

## 根因
- **核心原因**：`build_physical_lines` 会按宽间距把同一行的左侧标题与右侧页码拆成两条物理行；无引导点页又无法通过 `parse_toc_line` 判定为目录页。通用 XY-Cut/单列排序只按 `y` 排序，右侧页码与标题的微小基线偏移导致顺序颠倒。
- **代码定位**：`crates/layout-ir/src/xycut.rs` 的 `sort_owned_spans`；`crates/layout-ir/src/paragraph.rs` 的 `parse_toc_line` / `is_toc_page`。
- **诊断佐证**：构造 8 行右侧页码略低于标题基线的无引导点目录页，修复前排序结果出现页码行先于下一行标题。

## 修复
- **修改方案**：在 XY-Cut 通用排序前增加无引导点目录页检测：左区（`x0 < 0.75`）按视觉行合并章节号与标题，右区（`x0 >= 0.75`）筛选数字或罗马数字页码；以左区行垂直中心匹配最邻近右区页码（`|Δcy| < 0.6 * line_height`），校验水平间距 `gap >= 2.0 * font_size`、右边界 `x1` 对齐标准差 `< 0.015` 且有效行数 `>= 8`；命中后输出严格按左区行排序的 `title ... page` 行供后续 `TocEntry` 提取。同时 `parse_toc_line` 支持罗马数字页码标签。
- **代码变更**：`xycut.rs` 新增 `normalize_leaderless_toc_page` 与行合并辅助函数；`paragraph.rs` 扩展 `parse_toc_line` 页码标签解析；`semantic.rs` 增加端到端单元测试。
- **边界处理**：不满足 8 行、间距、右边界对齐标准差时回退原有 XY-Cut；未匹配的行仍保留在输出中不丢失；`LayoutMode::Raw` 不启用新逻辑。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 全部通过；`cargo clippy -j 1 --workspace --all-targets` 零警告。
- **手动验证场景**：
  1. `t702_leaderless_toc_page_pairs_right_page_numbers_by_center` 验证 8 行无引导点目录页零倒置。
  2. `t702_leaderless_printed_toc_builds_ordered_toc_entries` 验证全部生成有序 `TocEntry`，标题与页码一一对应。
