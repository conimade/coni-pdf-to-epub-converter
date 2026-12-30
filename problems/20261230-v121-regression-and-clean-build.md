# 问题记录：V1.2.1 关键回归场景缺少端到端守护，工作区 Clippy 存在多处告警

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-608 修复。

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2.1，`cargo test -j 1 --workspace` 与 `cargo clippy -j 1 --workspace --all-targets`。
- **操作步骤**：运行全量工作区测试与 Clippy 静态检查；抽查原生书签目录、单栏居中页、两端对齐散文三类样本。
- **预期结果**：三类 V1.2.1 回归场景有独立自动化测试保护；`cargo clippy --workspace --all-targets` 零告警。
- **实际结果**：修复前缺少上述三组黄金回归测试；Clippy 在 `layout-ir`、`core-pipeline`、`app-nsh` 与测试代码中报告约 50 处风格/依赖告警（含未使用的 `rayon`/`walkdir` 依赖，以及仅测试使用的 `quick-xml` 被列为常规依赖）。

## 根因
- **核心原因**：V1.2.1 各项修复缺少端到端回归用例，后续改动可能重新引入误判；工作区长期累积 Rust/Clippy 新增 lint 与冗余依赖，未纳入零告警门禁。
- **代码定位**：`crates/core-pipeline/tests/golden_layout.rs`、`crates/layout-ir/src/{semantic,xycut}.rs`、`crates/core-pipeline/src/{classifier,epub_writer,image_encode,layout_engine,ocr_engine,pipeline}.rs`、`crates/app-nsh/{build.rs,src/app.rs,src/cli.rs,src/state.rs,src/ui/mod.rs}`、`Cargo.toml`、`crates/core-pipeline/Cargo.toml`。

## 修复
- **修改方案**：在 `golden_layout.rs` 新增三组 V1.2.1 回归测试（原生书签权威目录、单栏防误切、两端对齐散文防无线表格）；逐项修复 Clippy 告警（范围判断、`chunks_exact` 常量块、`format!` 冗余、文档链接、索引循环、`map_or`、可折叠 `match`、`Default` 派生、`?` 运算符、`is_multiple_of`、测试配置初始化等）；移除未使用的 `rayon` 依赖，并将仅测试使用的 `quick-xml` 移入 `core-pipeline` 的 `[dev-dependencies]`。
- **代码变更**：新增 3 个 `golden_v121_*` 测试；`BookLayoutProfiler`/XY-Cut/TOC/列表/CSS 相关修复对应的断言全部保留；工作区 Cargo 依赖清单精简。
- **边界处理**：未改变任何业务逻辑与持久化格式；依赖调整仅移除未引用项，`quick-xml` 在测试构建中仍可用。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 全部通过（新增 3 个黄金回归测试）。
- **静态检查**：`cargo clippy -j 1 --workspace --all-targets` 零告警。
- **手动验证场景**：原生书签模式 `nav.xhtml` 含完整层级目录且无图注噪声；单栏居中页保持单栏阅读顺序；两端对齐散文不生成 `<table>`。
