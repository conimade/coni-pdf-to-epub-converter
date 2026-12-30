# 问题记录：V1.2.1 启发式规则在真实版面样本上的典型误判基线

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-601 自动化诊断流水线。

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2，`cargo test --workspace` 基线全绿（49 + 79 + golden）。
- **操作步骤**：运行新增诊断测试
  `cargo test -p core-pipeline --test diagnostics diagnostic_summary_is_reproducible -- --nocapture`，
  对仓库中可复现的合成样本（单栏正文页、单栏居中页、宽间距两端对齐散文页、大字号图注页、跨栏双栏页、整页外框页）统计 Layout IR 语义输出与 XY-Cut 栏数分布。
- **预期结果**：无启发式误判——单栏页保持 1 栏、两端对齐散文不产生 `<table>`、图注不产生 `Heading`、整页外框不产生 `Callout`。
- **实际结果（修复前基线）**：
  - `Heading` 总数 4：前 3 条全部是图注/表注/中文图题（`Figure 1: ...`、`Table 2: ...`、`图 3 ...`），第 4 条为跨栏论文标题；
  - `Table` 触发 1 次：宽间距两端对齐散文被误判为无线表格（`detect_aligned_table` 纯空白推断）；
  - `Callout` 触发 1 次：覆盖整页的装饰外框（宽 0.96 > 95%）被误判为 Callout；
  - `MarginNote` / `List` 触发 0 次；
  - 每页 XY-Cut 栏数分布：`[1, 1, 1, 2, 2, 1, 2, 1]`，其中单栏居中页被局部空白劈成 2 栏，宽间距散文页也被劈成 2 栏。

## 根因
- **核心原因**：
  1. `TypographyProfiler::heading_level` 仅按字号/加粗阈值判定，任何大字号图注、跨栏标题都会成为 `Heading`；没有以 PDF 原生书签为权威目录来源。
  2. `detect_tables` 在无规则线时回退到 `detect_aligned_table(spans, None, 3, 3)`，仅凭“多行宽间距 + 列左边界对齐”推断无线表格，两端对齐散文极易误触发。
  3. `detect_callouts` 对任何包含文本中心的 `FillBox` 全盘接收，未校验宽度占栏宽比例，也未要求底纹/完整边框，页面外框线被误当提示框。
  4. `BookLayoutProfiler` 只输出 `gutter_prior`，没有全书单栏锁定；`xy_cut` 先做垂直分栏且对跨栏元素只支持简单 top/bottom 回退，缺少“跨栏元素优先 Y 轴切分再二分栏”。
  5. `parse_toc_line` / `parse_list_line` 对引导点与悬挂缩进约束不足，列表判定未强制悬挂缩进，目录页行清理不完整。
- **代码定位**：
  - `crates/layout-ir/src/typography.rs` `TypographyProfiler::heading_level`
  - `crates/layout-ir/src/semantic.rs` `detect_tables` / `detect_aligned_table` / `detect_callouts`
  - `crates/layout-ir/src/profiler.rs` `BookLayoutProfiler::analyze`
  - `crates/layout-ir/src/xycut.rs` `xy_cut`
  - `crates/layout-ir/src/paragraph.rs` `parse_toc_line` / `parse_list_line`
- **诊断佐证**：上述诊断摘要输出由 `crates/core-pipeline/tests/diagnostics.rs` 可复现生成；`diagnostic_target_invariants` 作为最终修复验收门禁保留。

## 修复
- 本报告为 T-601 基线诊断记录；对应修复分别在 T-602~T-607 中落地并补充各自问题报告。

## 本机验证
- **自动化测试**：`cargo test -p core-pipeline --test diagnostics diagnostic_summary_is_reproducible -- --nocapture` 通过并输出上述基线摘要。
- **构建与静态检查**：`cargo test --workspace` 基线通过。
- **手动验证场景**：
  1. 单栏居中页局部空白导致 2 栏误切分；
  2. 宽间距散文被误判为 `<table>`；
  3. 大字号图注/表注被误判为 `Heading`；
  4. 整页外框被误判为 `Callout`。
