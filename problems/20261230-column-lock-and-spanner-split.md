# 问题记录：单栏书籍被局部空白误劈成双栏，双栏跨栏元素阻断左右栏顺序

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-605 修复。

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2，布局分栏阶段。
- **操作步骤**：对单栏居中/窄行页面运行 `reconstruct_pages(..., LayoutMode::Auto)`；对含页中跨栏横幅的双栏页面运行 XY-Cut。
- **预期结果**：典型单栏书籍全书锁定单栏；双栏页面的跨栏标题/横幅先按上下边界做 Y 轴水平切分，上下纯双栏区域分别按左右栏读取。
- **实际结果**：修复前单栏居中页被局部垂直空白劈成 2 栏；页中跨栏横幅导致 `xy_cut` 垂直分栏校验失败并退化为串行单栏。

## 根因
- **核心原因**：`BookLayoutProfiler` 只生成 `gutter_prior`，缺少全书单栏锁定；`xy_cut` 总是先做垂直分栏，跨栏元素仅在垂直分栏内部作为“位于列顶/底”的特殊情况处理，无法处理页中跨栏元素；`LayoutMode::Single` 分支还把 `column_left/right` 设为整页 0..1，导致首行缩进判断失真、段落无法合并。
- **代码定位**：`crates/layout-ir/src/profiler.rs` 的 `BookLayoutProfiler::analyze`；`crates/layout-ir/src/xycut.rs` 的 `xy_cut` 与 `sort_owned_spans`；`crates/layout-ir/src/semantic.rs` 的 `reconstruct_pages_with_bookmarks`。

## 修复
- **修改方案**：Pass 1 统计每页行宽中位数，若 >=65% 文本页行宽中位数 > 版心宽度 75%，置 `single_column_lock = true`，`Auto` 模式转为 `SingleColumn`；`xy_cut` 在垂直分栏前先探测跨过 gutter 的宽元素，按其上/下边界水平切分，跨栏带以单栏排序，上下子区域递归处理；单栏分支修正列边界以恢复段落合并。
- **代码变更**：`BookLayoutModel.single_column_lock`、`split_around_spanning_line`、`reconstruct_pages_with_bookmarks` 有效模式选择，以及 `Single` 分支列范围计算。
- **边界处理**：`Single` 显式模式与 `Double` 模式不受单栏锁影响；无跨栏元素时走原垂直分栏逻辑；跨栏带递归保证终止。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 全部通过；新增 `mid_page_cross_column_banner_splits_horizontally_before_columns` 与单栏/双栏锁定测试。
- **诊断验证**：诊断测试中容错后的单栏页全部保持 1 栏，双栏跨栏页水平切分后得到 2 栏。
