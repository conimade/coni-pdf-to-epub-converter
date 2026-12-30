# 问题记录：两端对齐散文被误判为无线表格、整页外框被误判为 Callout

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-604 修复。

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2，Layout IR 语义重建。
- **操作步骤**：运行诊断测试 `diagnostic_summary_is_reproducible`（含宽间距两端对齐散文页与整页装饰外框页）。
- **预期结果**：无规则线的散文页不产生 `Table`；覆盖整页的外框不产生 `Callout`。
- **实际结果**：修复前 `Table=1`（宽间距对齐文本被推断为无线表格）、`Callout=1`（0.96 宽外框被当作提示框），正文被切碎。

## 根因
- **核心原因**：`detect_tables` 在缺少规则线时回退到纯空白对齐推断 `detect_aligned_table(spans, None, 3, 3)`；`detect_wired_table` 只要求 1 行 1 列；`detect_callouts` 只检查 FillBox 内是否有文本，未校验底纹/边框与栏宽占比。
- **代码定位**：`crates/layout-ir/src/semantic.rs` 中 `detect_wired_table`、`detect_tables`、`detect_callouts`。

## 修复
- **修改方案**：删除纯空白无线推断；有线表格要求规则网格至少 2 行 2 列（>=3 横线且 >=3 竖线）；无竖线时仅接受三条横向规则（顶/表头/底）且内部至少 2 行 2 列对齐单元格；Callout 要求 `is_shaded || has_border`，框宽占页面栏宽 50%~95%。
- **代码变更**：`semantic.rs` 收紧上述三个函数，并更新合成测试夹具宽度（表格/提示框仍满足新规则）。
- **边界处理**：外框覆盖整页（宽度 >95%）被排除；普通宽间距段落不再进入 Table 分支；三线表与完整网格表仍可识别。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 通过；诊断摘要 `Table` 与 `Callout` 均由 1 降为 0。
- **手动验证场景**：新增三线表识别测试与整页外框拒绝测试均通过。
