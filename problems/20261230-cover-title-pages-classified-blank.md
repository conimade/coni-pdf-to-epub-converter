# 问题记录：封面与扉页被误判为空白页，未嵌入 EPUB

## 作者
- DeepSeek

## 现象
- **环境**：Windows 10/11 x64，coni-pdf-to-epub-converter（Rust + NSH + Pdfium）
- **操作步骤**：添加含封面、扉页的 PDF（如《CSS Cookbook(第3版)》），查看右侧单页预览并执行自动混合转换。
- **预期结果**：第 1 页（封面）与第 2 页（扉页）作为图片页原样嵌入 EPUB 对应位置。
- **实际结果**：第 1、2 页被标记为 `[空白页]`，提示“空白页，不生成内容”，转换后 EPUB 丢失封面与扉页。

## 根因
- **核心原因**：`PageClassifier` 仅根据“有效字符数 == 0 且图片包围盒覆盖率 <= 50%”判定空白页。封面/扉页常以 Form XObject 或矢量绘图绘制，`page.objects()` 读不到页面级图片对象（`image_ratio` 为 0），且无可提取文本，于是落入 `PageRoute::Blank`。
- **代码定位**：
  - `crates/core-pipeline/src/classifier.rs`：`extract_features` / `classify_features` 的空白页规则。
  - `crates/core-pipeline/src/pipeline.rs`：`PageRoute::Blank` 分支直接跳过，不生成任何内容。
  - `crates/core-pipeline/src/model.rs`：`PageRoute` / `ContentBlock` 缺少图片页类型。
- **诊断佐证**：截图中第 1、2 页缩略图明显有内容，但路由标签为 `[空白页]`，说明文本与页面对象特征都为空，仅特征统计无法区分“真实空白”与“仅渲染可见”。

## 修复
- **修改方案**：
  1. 对无文本页面增加渲染像素探测（128px 缩略图，统计非白像素占比 `ink_ratio`）；`ink_ratio >= 0.002` 判为 `PageRoute::ImagePage`，否则才判 `Blank`。
  2. 新增 `PageRoute::ImagePage` 与 `ContentBlock::PageImage`；流水线将图片页按 150 DPI 光栅化并嵌入对应位置章节。
  3. EPUB 写出器对纯图片章节隐藏章节标题，并添加全页图片样式（`page-image` / `page-image-body`）。
  4. 所有写入 EPUB 的图片（图片页、OCR 原图对照、内嵌插图）统一使用 `mozjpeg-rs`：`Encoder::max_compression()` + `quality(80)` + `Subsampling::S420`，并新增 `image_encode` 模块；PNG 输出改为 JPEG（`.jpg` / `image/jpeg`），透明通道先合成到白底。
  5. GUI 预览新增 `[图片页]` 标签与详情文案及配色。
- **代码变更**：
  - `crates/core-pipeline/src/classifier.rs`：`PageFeatures.ink_ratio`、`measure_ink_ratio`、`PageRoute::ImagePage` 规则。
  - `crates/core-pipeline/src/pipeline.rs`：`ImagePage` 转换分支、`encode_page_jpeg`。
  - `crates/core-pipeline/src/model.rs`、`epub_writer.rs`、`assets/default.css`：图片页 IR 与全页图片 XHTML/CSS。
  - `crates/core-pipeline/src/image_encode.rs`：mozjpeg-rs 统一压缩入口。
  - `crates/core-pipeline/src/text_extract.rs`：内嵌插图改用 JPEG 压缩。
  - `crates/app-nsh/src/state.rs`、`ui/mod.rs`：图片页标签与徽章颜色。
- **边界处理**：仅在 `valid_chars == 0` 时执行渲染探测，不影响文本页性能；真正空白页渲染为纯白，`ink_ratio = 0`，仍判为 `Blank`；纯图片章节不渲染重复标题；图片压缩失败时优雅跳过或记录警告。

## 本机验证
- **自动化测试**：
  - `cargo test -p core-pipeline`：56 passed，0 failed（含新增封面/扉页图片页集成测试、空白页回归测试、JPEG 压缩与透明通道测试）。
  - `cargo test -p app-nsh -j 8`：8 passed，0 failed（含 `[图片页]` 标签测试）。
- **构建与部署**：`cargo check --workspace --all-targets` 通过。
- **手动验证场景**：
  1. 自动模式下第 1、2 页显示 `[图片页]`，EPUB 中按顺序出现 2 张 JPEG 页面图，且图片章节无多余标题。
  2. 真正空白页仍显示 `[空白页]`，不生成内容。
  3. 内嵌插图与 OCR 原图对照模式资源扩展名均为 `.jpg`，媒体类型为 `image/jpeg`。
