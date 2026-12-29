# 封面页被送入 OCR 且 DirectML 推理挂起，导致点击转换后无进度

## 报告
  - 当前写报告者：AI Agent（DeepSeek）

## 问题
- **环境**：Windows 10.0.26300，Intel i5-10310U + Intel UHD Graphics（驱动 31.0.101.2114），coni-pdf-to-epub-converter `8876e23`
- **复现步骤**：
  1. 在 GUI 中选中一个零文本、整页位图的 PDF 封面页（例如 `ConiPainter_v1.7…pdf`）。
  2. 点击“开始转换”。
  3. 或对扫描类 PDF 首张图片页执行转换。
- **预期结果**：封面页作为图片页输出，不执行 OCR；转换进度持续推进。
- **实际结果**：封面页被判定为 `OcrScan` 并进入 OCR；当启用 DirectML 时推理无限挂起，进度条纹丝不动（用户反馈“转换没有动静，进度不会变”；同时 GUI 在 OCR 长任务中看似假死/退出）。

## 原因
- **根本原因**：
  1. 分类器规则 2 优先于规则 4：`valid_chars < 20 && image_ratio > 0.50` 先把“零文本整页位图”的封面页判成 `OcrScan{LowTextHighImage}`，导致封面被送去 OCR。
  2. OCR 引擎默认优先尝试 DirectML。在部分集成显卡/驱动上 DirectML 会话创建成功但推理永久阻塞，没有超时或回退，整个转换线程卡死。
- **代码定位**：
  - `crates/core-pipeline/src/classifier.rs`：`PageClassifier::classify_features` / 新增 `classify_page_at`、`classify_features_at`。
  - `crates/core-pipeline/src/pipeline.rs`：两处 `PageClassifier::classify_page(&page)` 改为 `classify_page_at(&page, i)`。
  - `crates/core-pipeline/src/ocr_engine.rs`：`build_session` 与 `OcrEngine::from_model_dir`。
- **现象验证**：
  - 用特征提取工具确认 `ConiPainter_v1.7` 第 0 页为 `chars=0 img_ratio=1.000`，原规则输出 `OcrScan{LowTextHighImage}`；`Learning.JavaScript.Design.Patterns` 第 0 页同样为整页位图封面。
  - 单独运行 OCR 调试程序：CPU 推理约 176ms 返回；DirectML 在 30s 超时后仍未返回，证实挂起发生在 GPU 推理阶段。
  - `cargo test -p core-pipeline` 中依赖 OCR 的端到端测试在 DirectML 下 60s 无响应并被终止。

## 修复
- **修改方案**：
  1. 增加页面索引感知的分类入口：第 0 页在零文本且存在可见内容（整页位图或墨迹）时直接路由为 `PageRoute::ImagePage`，永不 OCR；后续页面的扫描图仍走 OCR。导出过程中把页码传入分类器。
  2. DirectML 改为显式开启：仅当环境变量 `CONI_OCR_ENABLE_DIRECTML=1`（或 true/yes）时才尝试 GPU，默认使用多线程 CPU 推理，避免不同驱动上的无限阻塞。
- **修改内容**：
  - `crates/core-pipeline/src/classifier.rs`：新增 `classify_page_at` / `classify_features_at`，补充封面页路由单元测试。
  - `crates/core-pipeline/src/pipeline.rs`：两条转换路径均改用带页码的分类。
  - `crates/core-pipeline/src/ocr_engine.rs`：新增 `directml_opt_in()`，`from_model_dir` 默认强制 CPU。
- **边界处理**：含文本的第 0 页仍按正常规则分类；非零页的扫描图片仍走 OCR；GPU 能力保留为 opt-in，不影响已有 CPU 路径与模型下载逻辑。

## 验证
- **自动化测试**：`cargo test -p core-pipeline` 全部通过（含新增封面页分类测试）；`cargo test -p app-nsh` 8 项全部通过。
- **构建验证**：`cargo build --release -p app-nsh` 成功。
- **手动验证**：CPU 模式 OCR 调试程序正常返回识别结果；`Learning.JavaScript.Design.Patterns` 等含封面位图的 PDF 第 0 页不再进入 OCR。
