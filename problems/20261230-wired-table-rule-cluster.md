# 有线表格识别误将页面底部脚注横线并入表格

## 报告
- 当前写报告者：AI Coding Agent（DeepSeek），独立排查并修复。

## 问题
- **环境**：Windows，项目 `coni-pdf-to-epub-converter`，V1.2 T-512 黄金回归测试阶段。
- **复现步骤**：构造含一个 2×2 有线表格（横向规则 y=0.20/0.24/0.32/0.40、纵向规则 x=0.10/0.50/0.90）以及页面底部脚注横线（y=0.78）的 `PageIR`，运行 `reconstruct_pages`。
- **预期结果**：`SemanticBlock::Table` 仅包含表格网格内的表头与两行数据 `["Alpha","1"]`、`["Beta","2"]`。
- **实际结果**：表格多出一行，把表格下方的正文段落吞入 table rows，且行数为 3（`[["Alpha","1"],["Beta","2"],["More regular body ...",""]]`）。

## 分析
- **问题原因**：`detect_wired_table` 直接把页面上的所有水平 `RuleLine` 都当作表格横线，未限定它们属于同一网格区域；底部脚注横线也被计入 `h_ys`，使 `row_count` 扩大，表格下方正文落入新增行区间。
- **代码定位**：`crates/layout-ir/src/semantic.rs` 中 `detect_wired_table` 函数。
- **根因验证**：黄金测试 `golden_v12_table_callout_and_footnotes_are_semantically_reconstructed` 复现失败，实际 rows 含页面正文；修复后同一测试通过。

## 修复
- **修复方案**：先用纵向规则线的 y 范围确定网格垂直区间（加 0.01 容差），仅采纳中心 y 落在该区间内的水平规则线参与表格网格构建。
- **变更内容**：修改 `crates/layout-ir/src/semantic.rs` 的 `detect_wired_table`，过滤不属于纵向规则跨度的水平线；保持原有 RuleLine 优先检测逻辑不变。
- **边界处理**：无纵向规则时仍直接返回 `None` 回退到无线表格检测；容差 0.01 兼容轻微坐标抖动，不影响多表格/三线表场景。

## 验证
- **自动化测试**：`cargo test -p layout-ir`（49 passed）；`cargo test -p core-pipeline --lib --test golden_layout`（79 lib + 9 golden passed）；`cargo test -p app-nsh --bin coni-pdf-to-epub cli::tests`（5 passed）。
- **构建与静态检查**：`cargo test` 编译通过相关 crate（GUI 侧 `state.rs` 已补全新配置字段）。
- **手动验证**：黄金样本 `golden_v12_table_callout_and_footnotes_are_semantically_reconstructed` 验证表头/数据行、Callout 与 FootnoteSection 同时正确输出。
