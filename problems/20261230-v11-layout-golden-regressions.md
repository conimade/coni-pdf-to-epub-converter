# 问题记录：V1.1 版面重构在黄金样本回归中暴露的分栏/页眉/代码缩进缺陷

## 作者
- DeepSeek

## 现象
在 T-303/T-401 的合成黄金样本回归测试中发现：
1. **双栏论文**：同一基线的左右栏文本被合并成一条跨栏长行（`Left column line one.Right column line one.`），导致 XY-Cut 无法识别栏间空白，阅读顺序变成跨栏混排。
2. **通栏标题 + 双栏正文**：居中标题横跨栏间空白时，Gutter 检测因“所有 x 区间均被覆盖”而返回 `None`，退化为整页单栏。
3. **短文档页眉过滤**：2–3 页文档中 `ceil(总页数 × 30%) == 1`，仅出现一次的封面/标题行被误判为重复页眉删除。
4. **技术书代码块缩进**：真实 Pdfium 文本行包围盒高度小于 `font_size`，按 `height × 0.6` 估算等宽字符宽度会把 4 空格缩进放大为 5/6 空格。

## 根因
- `core-pipeline/src/text_extract.rs`：`cluster_layout_fragments` 未按水平间距拆分同一 Y 行内的碎片，左右栏拼成同一行。
- `crates/layout-ir/src/xycut.rs`：`find_vertical_gutter` 只接受完全无覆盖的空白列，未将跨栏行视为 spanner（通栏标题/脚注）；同时采样点使用严格开区间，边界处覆盖统计失真。
- `crates/layout-ir/src/header_footer.rs`：最小重复页数未设下限 2。
- `crates/layout-ir/src/paragraph.rs`：等宽缩进按归一化 `bbox.height` 计算，忽略了 x/y 分别按页宽/页高归一化及字体包围盒高度差异。

## 修复
- 提取层新增 `cluster_layout_fragments`：同一基线的字符按 `> 1.5 × font_size` 的水平间隙拆分为独立 `TextSpan`；`cluster_lines` 保持原行为供 V1.0 `raw` 模式使用。
- Gutter 检测改为最小覆盖扫描，支持通栏 spanner 位于双栏正文上方/下方时先输出 spanner 再按左右栏递归；无效时完整回滚行集合。
- 页眉/页脚模板重复页数下限固定为 `max(2)`，并通过跨页频次统计保留唯一正文。
- `PageLayoutInput` 增加 `page_width_pt`；等宽代码缩进改用 `0.6 × font_size / page_width_pt` 计算单字符步进宽度（保留非等宽代码符号的旧回退）。

## 本机验证
- `cargo test -p layout-ir`：26 passed。
- `cargo test -p core-pipeline --test golden_layout`：7 passed（四类黄金样本 + OCR 图片区域过滤 + 300 页性能 0.33s）。
- `cargo test --workspace -j 1`：全部通过（core-pipeline 71 + golden 7，layout-ir 26，app-nsh 13）。
