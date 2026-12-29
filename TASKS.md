  
# TASKS.md — coni-pdf-to-epub-converter 原子化开发任务清单

> **执行规则（AI Coding Agent 必读）**：
> 1. **单任务闭环**：每次仅认领一个状态为 `[ ]` 的任务，完成后必须通过 `cargo check` / `cargo test` 验证，更新状态为 `[x]` 后再进入下一个任务。
> 2. **数据安全红线**：任何测试或运行逻辑严禁修改或删除源 PDF 文件；所有测试临时文件必须生成在系统 `std::env::temp_dir()` 下并在测试结束时清理。
> 3. **Windows 兼容性**：确保路径处理兼容 Windows 反斜杠与长路径，外部二进制（`pdfium.dll`）加载失败时需返回清晰的中文错误提示而非直接 Panic。

---

## 阶段一：工程骨架与基础类型定义

- [ ] **T01: 初始化 Cargo Workspace 与目录骨架**
  - **目标**：创建根 `Cargo.toml`（配置 `crates/core-pipeline` 与 `crates/app-nsh`）、`docs/PRD.md`、`docs/TECH_SPEC.md` 及基础 `.gitignore`。
  - **验收标准**：`cargo metadata --format-version 1` 正常输出两个 member crate，无依赖冲突。

- [ ] **T02: 定义核心错误类型与 Semantic IR 数据模型 (`core-pipeline/src/error.rs`, `model.rs`)**
  - **目标**：使用 `thiserror` 定义 `PipelineError`（覆盖 Pdfium 加载失败、加密 PDF、OCR 模型缺失、IO 异常）；定义 `ConversionConfig`、`PageRoute`、`BookDocument`、`Chapter`、`ContentBlock` 结构体。
  - **验收标准**：`cargo test -p core-pipeline` 编译通过，所有公共结构体实现 `Debug, Clone, Serialize, Deserialize`。

---

## 阶段二：PDF 加载与单页自动判别器

- [ ] **T03: 封装 `pdfium-render` 安全加载器 (`core-pipeline/src/pdf_loader.rs`)**
  - **目标**：实现动态加载 `pdfium.dll`（优先查找可执行文件同级目录与 `assets/` 目录），支持打开 PDF、获取总页数、提取内置书签（Outlines）及生成单页缩略图（RGBA -> PNG bytes）。
  - **验收标准**：编写单元测试验证不存在文件、损坏文件与动态库缺失时的错误处理，不发生未捕获 Panic。

- [ ] **T04: 实现单页类型自动判别器 (`core-pipeline/src/classifier.rs`)**
  - **目标**：实现 `PageClassifier::classify_page(&PdfPage) -> PageRoute`，完整覆盖：
    1. 有效字符数 `< 20` 且图像覆盖率 `> 50%` -> `OcrScan(LowTextHighImage)`
    2. 替换字符/私用区乱码率 `> 15%` -> `OcrScan(BrokenUnicode)`
    3. 路径对象 `> 500` 且字符数为 `0` -> `OcrScan(VectorOutlinedPath)`
    4. 其余有效文本页 -> `VectorText`
  - **验收标准**：针对模拟构造的 4 类页面边界条件编写单元测试并全部通过。

---

## 阶段三：双通道核心转换引擎

- [ ] **T05: 实现标准矢量文本提取与段落合并 (`core-pipeline/src/text_extract.rs`)**
  - **目标**：提取页面字符与边界框（BBox），实现基于 Y 轴容差的物理行聚类，以及基于行距突变与首行缩进的逻辑段落合并。
  - **验收标准**：单元测试验证断行中文句子能够无缝合并为完整段落，且独立段落不会被错误粘连。

- [ ] **T06: 实现页眉页脚过滤、字号目录推断与内嵌插图提取 (`core-pipeline/src/text_extract.rs`)**
  - **目标**：统计前 20 页顶/底部重复文本并过滤页眉页脚；按基准字号 1.25 倍以上识别 `Heading` 拆分章节；提取页面内非全屏位图并按 Y 坐标插入 `ContentBlock::Image`。
  - **验收标准**：单元测试验证带页码页眉与多级标题的文档能正确输出干净的 `Vec<Chapter>`。

- [ ] **T07: 实现 OCR 模型管理器 (`core-pipeline/src/model_mgr.rs`)**
  - **目标**：管理 PP-OCR 检测模型（`det.onnx`）、方向分类模型（`cls.onnx`）、识别模型（`rec.onnx`）及字典文件（`keys.txt`）在 `%LOCALAPPDATA%` 的存储状态检查、SHA-256 校验与异步下载进度回调。
  - **验收标准**：单元测试验证缺失模型检测、损坏文件哈希校验失败拦截逻辑。

- [ ] **T08: 实现离线 PaddleOCR 推理与双栏阅读序重组 (`core-pipeline/src/ocr_engine.rs`)**
  - **目标**：基于 `ort`（启用 DirectML 优先 + CPU 回退）封装 DBNet 检测、方向旋转纠偏与文字识别；实现双栏检测与从上到下、从左到右的阅读顺序重排，支持“纯流式”与“原图对照”双输出模式。
  - **验收标准**：使用生成的测试文字图片验证端到端 OCR 识别返回非空正确文本及边界框排序。

---

## 阶段四：EPUB 3.0 规范打包与混合管线串联

- [ ] **T09: 实现 EPUB 3.0 规范构建器与原子落盘 (`core-pipeline/src/epub_writer.rs`)**
  - **目标**：将 `BookDocument` 序列化为标准 EPUB 3.0 ZIP 包（严格保证 `mimetype` 首文件无压缩存储，生成 `META-INF/container.xml`、`content.opf`、`toc.ncx`、`nav.xhtml`、样式表与章节 XHTML）；写入目标路径时先写 `.tmp` 再原子重命名，重名自动追加序号。
  - **验收标准**：单元测试生成 EPUB 文件并校验 ZIP 条目结构、XML 合法性及重名防覆盖逻辑。

- [ ] **T10: 串联逐页混合路由转换流水线 (`core-pipeline/src/pipeline.rs`)**
  - **目标**：整合 `PdfiumLoader` -> `PageClassifier` -> `TextExtractor` / `OcrEngine` -> `EpubWriter`，通过 `crossbeam-channel` 发送逐页进度与检测结果事件，支持取消令牌（CancellationToken）与单页手动模式覆写。
  - **验收标准**：集成测试验证混合路由调度逻辑与中途取消任务的即时响应。

---

## 阶段五：Windows NSH 桌面端 GUI 实现

- [ ] **T11: 搭建 NSH 应用程序主窗口与线程通信桥 (`app-nsh/src/main.rs`, `state.rs`)**
  - **目标**：配置 `build.rs`（Windows High-DPI 清单与图标），初始化 NSH 原生窗口，建立 UI 线程与后台 `core-pipeline` 线程池的双向消息循环。
  - **验收标准**：`cargo build -p app-nsh` 编译通过，启动后弹出原生 Windows 窗口且关闭无残留进程。

- [ ] **T12: 实现文件拖拽导入、顶部配置栏与批量队列视图 (`app-nsh/src/ui/toolbar.rs`, `queue.rs`)**
  - **目标**：支持从资源管理器拖拽 `.pdf` 文件/文件夹加入队列；实现顶部全局模式切换（自动混合 / 强制文本 / 强制 OCR）、输出目录选择及每项任务的实时进度条与状态徽章。
  - **验收标准**：界面交互流畅，批量添加文件后队列状态与进度条随事件实时刷新。

- [ ] **T13: 实现右侧单页预览、通道标签展示与单页覆写交互 (`app-nsh/src/ui/preview.rs`)**
  - **目标**：展示选中 PDF 的页面缩略图列表及自动检测结果标签（`[文本解码]` / `[OCR识别]`），允许用户点击切换单页路由模式并重新触发转换；集成首次使用 OCR 时的模型一键下载弹窗。
  - **验收标准**：全链路端到端跑通“拖拽 PDF -> 自动检测展示 -> 单页微调 -> 转换输出可正常阅读的 EPUB 文件”。