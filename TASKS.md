 
 
 # coni-pdf-to-epub-converter V1.2 实施任务清单 (TASKS)

执行前先读 docs/v1.2/PRD.md 与 docs/v1.2/TECH_SPEC.md。
执行规范：按 Phase 顺序逐个任务闭环推进；每个任务完成后需通过 cargo test 单元测试及样本回归验证，再进入下一任务。全部完成后将已归档任务移入 archives/v1.2-tasks-completed.md。

 ## Phase 1：底层字形清洗、字符级聚类与矢量路径提取

- [ ] T-501：升级 layout-ir 数据结构以支持矢量路径与富语义块
	• 目标：扩展 crates/layout-ir/src/ir.rs，新增 RuleLine、FillBox、ParagraphKind（Prose / Plain）、FootnoteItem，以及 SemanticBlock 变体（List、Table、Callout、MarginNote、TocEntry、FootnoteSection）。
	• 细节：保持 serde 序列化向后兼容，为新增字段提供 #[serde(default)] 默认值，确保旧版 JSON 用例不破坏。
	• 验收：cargo test -p layout-ir 全部通过，序列化反序列化测试覆盖所有新增类型。
- [ ] T-502：实现字符级基线聚类与自适应字距空格合成
	• 目标：重构 crates/core-pipeline/src/text_extract.rs，由 Span 级提取升级为基于 Pdfium 单字符边界框的视觉基线聚类，动态计算每行字距阈值合成单词空格。
	• 细节：同行内正常间距仅插入 1 个空格（折叠两端对齐拉宽的大空白），超大跨度记录 has_wide_gap 标记；补全英文逗号/分号后紧跟大写字母时的缺失空格。
	• 验收：针对无空格字符的 IEEE/LaTeX 样本提取后，单词边界还原准确率 ≥ 99%，无连续多空格残留。
- [ ] T-503：实现 PDF 畸形控制符与连字映射清洗器 (GlyphSanitizer)
	• 目标：清理提取文本中的不可见控制字符（如行尾 U+0002、U+001F）与 TeX/Type1 偏移连字（fi、fl、ffi 等）。
	• 细节：将行尾控制符归一化为软连字符 \u{00AD} 以供后续断词拼接；仅在前后紧邻 ASCII 字母时还原连字映射，避免误伤正常控制符。
	• 验收：包含 U+0002 行尾连字符与私有区连字的测试用例 100% 干净还原。
- [ ] T-504：提取 PDF 矢量线段 (RuleLine) 与填充框 (FillBox)
	• 目标：在 crates/core-pipeline/src/text_extract.rs 中遍历页面路径对象，提取水平/垂直分割线与带边框/浅色底纹的矩形区域写入 PageIR。
	• 验收：--dump-layout-ir 导出的 JSON 中可准确看到页眉横线、分栏竖线及表格网格线坐标。

## Phase 2：全书两遍扫描建模与版面分割增强

- [ ] T-505：实现全书两遍扫描先验建模器 (BookLayoutProfiler)
	• 目标：在 crates/layout-ir 中新增 Pass 1 统计分析模块，计算全书标准版心边界、双栏中缝强先验 gutter_prior 与标准缩进步长。
	• 验收：对全书超过 40% 页面为双栏的文档，能准确锁定中缝中心坐标并在单页稀疏排版时提供先验约束。
- [ ] T-506：增强版面分割器支持矢量线条硬隔离、边注与首字下沉合并
	• 目标：升级 crates/layout-ir/src/xycut.rs，接入顶部/底部横线隔离（页眉与脚注区域）、中线竖线硬分栏、非对称窄边栏（MarginNote）识别以及章节首字下沉（Drop Cap）拼接。
	• 验收：带竖线分隔的双栏页与带侧边栏的技术书样本分栏及顺序准确率 100%，首字下沉不再被误判为 H1。

## Phase 3：富语义结构识别与断词/短行排版优化

- [ ] T-507：实现目录页 (TocDetector) 与有序/无序列表 (ListDetector) 识别
	• 目标：在 crates/layout-ir/src/semantic.rs 中识别包含引导点与右对齐页码的目录页，以及具备项目符号/序号与悬挂缩进的列表区块。
	• 验收：目录页不再粘连成段并可关联章节链接；多级或折行列表项准确聚合为 SemanticBlock::List。
- [ ] T-508：实现有线/无线表格重构 (TableDetector) 与 Callout 提示框识别
	• 目标：利用 RuleLine 网格与多列垂直对齐锚点识别表格并生成 SemanticBlock::Table；识别 FillBox 内部的提示框文本聚合为 SemanticBlock::Callout。
	• 验收：三线表与网格表行列结构完整保留，提示框正文不与外部段落混淆。
- [ ] T-509：优化段落合并器：短行分类 (ParagraphKind::Plain) 与词典辅助英文断词
	• 目标：升级 crates/layout-ir/src/paragraph.rs，基于行填充率区分长散文与名单/短行；内置轻量英文高频词缀词典，修复窄栏无连字符英文硬截断（如 Sacr + amento）。
	• 验收：编委名单、版权页等短行全部标记为 Plain；窄栏无连字符截断词还原准确率 ≥ 90%。
- [ ] T-510：实现代码块行号剥离与页面底部脚注抽离
	• 目标：在 crates/layout-ir/src/semantic.rs 中自动剥离代码块左侧递增行号列；将底部横线下方或页面底部小字号脚注抽离并聚合成 SemanticBlock::FootnoteSection。
	• 验收：带行号的代码块转换后无行号污染；跨页正文不再被页面底部脚注打断。

## Phase 4：EPUB 3 富语义渲染与视觉调试工具

- [ ] T-511：升级 EPUB 3 生成器与默认精排样式 (default.css)
	• 目标：修改 crates/core-pipeline/src/epub_writer.rs 与 assets/default.css，渲染 p.prose / p.plain、<ul>/<ol>、<table>、<aside>、<blockquote> 及 EPUB 3 原生弹窗脚注（epub:type="noteref" / footnote"）。
	• 验收：生成的 EPUB 通过结构校验，短行左对齐不拉伸，点击上标可弹出脚注预览。
- [ ] T-512：实现视觉调试叠加图导出 (--dump-debug-pages) 与回归验证
	• 目标：在 crates/app-nsh/src/cli.rs 与 core-pipeline 中接入 --dump-debug-pages <dir>，输出标注文本行、图像、矢量线与阅读顺序编号的 PNG 调试图；补充 V1.2 黄金样本回归测试。
	• 验收：300 页矢量 PDF 端到端转换耗时 ≤ 2.5s，调试 PNG 清晰标注版面分割与阅读顺序。