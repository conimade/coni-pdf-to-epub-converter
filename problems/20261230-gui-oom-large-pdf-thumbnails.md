# 大型 PDF 转换中途 GUI 因缩略图重复拷贝导致内存耗尽退出

## 报告
  - 当前写报告者：AI Agent（DeepSeek）

## 问题
- **环境**：Windows 10.0.26300，`TCP-IP Architecture, Design and Implementation in Linux.pdf`（110MB，786 页），Release 版桌面程序
- **复现步骤**：
  1. 启动 GUI 并打开该 786 页 PDF，等待预览缩略图加载完成。
  2. 点击“开始转换”。
  3. 转换进度推进到约一半时，程序自动退出。
- **预期结果**：786 页全部转换完成并在下载目录生成 EPUB。
- **实际结果**：转换到约 65 秒时进程异常退出（退出码 `0xC0000018` 类内存分配失败，stderr 输出 `memory allocation of 193600 bytes failed`），内存峰值一度达到约 6.1GB，EPUB 未生成。

## 原因
- **根本原因**：
  1. 预览面板每次 UI 状态更新都会为全部页面重建视图，并用 `t.rgba.clone()` 深拷贝每张缩略图的 RGBA 像素；786 页的缩略图合计约 114MB，而转换期间每 40ms 都会触发一次状态更新，旧视图/图片在 NSH 中未被及时释放，内存线性膨胀直至分配失败退出。
  2. 首个封面页仅含 18 个可提取字符但整页为位图，原封面判断要求 `valid_chars == 0`，导致仍被送去 OCR。
- **代码定位**：
  - `crates/app-nsh/src/main.rs`：40ms 定时器无条件 `state.update`。
  - `crates/app-nsh/src/ui/preview.rs`：每次渲染拷贝全部缩略图像素。
  - `crates/app-nsh/src/state.rs`：`Thumb.rgba` 为 `Vec<u8>`。
  - `crates/core-pipeline/src/classifier.rs`：首页封面判定的字符数条件过严。
- **现象验证**：Windows 事件日志中无 Application Error 记录，属于 Rust 分配失败 abort；通过 GUI 自动化在等待缩略图加载后点击开始，稳定复现内存增长至 5.7GB~6.1GB 后退出；直接调用核心流水线转换成功，确认问题位于 UI 层。

## 修复
- **修改方案**：
  1. 缩略图像素改为 `Arc<[u8]>` 共享，预览渲染只克隆 `Arc` 指针，不再深拷贝像素。
  2. UI 事件处理合并节流：进度/缩略图类事件最多约每 300ms 批量应用一次；完成、失败、检查结果、批量结束等关键事件仍立即处理。
  3. 首页封面判定放宽为“首页 + 可提取字符 < 20 + 整页位图”即路由为 `ImagePage`，不再 OCR。
  4. 按需求将默认输出目录改为用户下载目录（`%USERPROFILE%\Downloads`），工具栏显示“默认下载目录”，未显式设置时流水线输出到该目录。
- **修改内容**：
  - `crates/app-nsh/src/state.rs`、`crates/app-nsh/src/ui/preview.rs`：缩略图数据共享。
  - `crates/app-nsh/src/main.rs`：事件节流与关键事件优先处理。
  - `crates/core-pipeline/src/classifier.rs`、`crates/core-pipeline/src/pipeline.rs`：封面页路由与带页码分类。
  - `crates/core-pipeline/src/model.rs`：新增 `default_output_dir()`。
  - `crates/app-nsh/src/ui/toolbar.rs`：默认输出路径提示。
- **边界处理**：含正常文本的首页仍走矢量文本；第 1 页之后的扫描页仍走 OCR；用户显式选择输出目录时仍优先使用自选目录；无 HOME 环境变量时回退到源 PDF 所在目录。

## 验证
- **自动化测试**：`cargo test -p core-pipeline` 57 项通过；`cargo test -p app-nsh` 8 项通过（新增封面含少量字符仍为图片页的测试）。
- **构建验证**：`cargo build --release -p app-nsh` 成功。
- **手动验证**：
  1. 以 786 页 110MB PDF 启动 Release GUI，等待缩略图加载后点击“开始转换”，全程完成并生成 EPUB。
  2. 全程监控内存峰值约 457MB（修复前超过 6GB 后崩溃），结束后进程保持运行无报错。
  3. 生成文件位于 `%USERPROFILE%\Downloads`，验证默认输出目录正确。
