# 问题记录：OCR 模型下载地址拼接重复 `FilePath` 参数导致 ModelScope 返回 404

## 作者
  - DeepSeek

## 现象
- **环境**：Windows 11，NSH 桌面应用（`app-nsh`），Rust workspace `coni-pdf-to-epub-converter`。
- **操作步骤**：首次启动应用，在“正在准备 OCR 模型”弹窗中点击“下载模型”。
- **预期结果**：从 ModelScope `RapidAI/RapidOCR` 仓库依次下载 `det.onnx`、`cls.onnx`、`rec.onnx`、`keys.txt`。
- **实际结果**：立即失败，错误信息显示请求 URL 为
  `https://www.modelscope.cn/api/v1/models/RapidAI/RapidOCR/repo?Revision=master&FilePath=onnx/PP-OCRv4&FilePath=onnx/PP-OCRv4/det/ch_PP-OCRv4_det_mobile.onnx`，
  服务端返回 `status code 404`。

## 根因
- **核心原因**：`DEFAULT_MODEL_BASE_URL` 已经包含 `FilePath=onnx/PP-OCRv4`，而 `default_model_specs()` 又在拼接时追加了 `&FilePath=onnx/PP-OCRv4/...`，最终 URL 中出现两个 `FilePath` 查询参数，且第二个路径重复了 `PP-OCRv4` 目录。ModelScope API 只识别单个 `FilePath` 参数，因此返回 404。
- **代码定位**：`crates/core-pipeline/src/model_mgr.rs` 中的 `DEFAULT_MODEL_BASE_URL` 与 `default_model_specs()`。
- **诊断佐证**：通过代理对正确的单参数 URL 执行 HEAD 请求返回 `200` 且 `Content-Length=4745517`；实际下载后 SHA-256 与代码内置期望值完全一致（`det.onnx`：`d2a7720d...49da9`）。

## 修复
- **修改方案**：将 `DEFAULT_MODEL_BASE_URL` 改为不带 `FilePath` 的仓库 API 基地址 `https://www.modelscope.cn/api/v1/models/RapidAI/RapidOCR/repo?Revision=master`，各模型 URL 仅在末尾拼接一次 `&FilePath=...`；同时规范化环境变量覆盖值末尾的 `&`/`=`/`?`。
- **代码变更**：
  - `crates/core-pipeline/src/model_mgr.rs`：更新 `DEFAULT_MODEL_BASE_URL`、`default_model_specs()` 的 base 清理逻辑，并新增回归测试 `default_model_urls_have_single_file_path_and_expected_names`。
- **边界处理**：
  - 保持 `CONI_OCR_MODEL_BASE_URL` 环境变量覆盖能力不变（现在应传入仓库 API 基地址）。
  - 仅修正 URL 构造，不影响已下载模型的校验、断点续传与原子写入逻辑。
  - 通过代理实际下载四个文件验证：`cls.onnx`、`det.onnx`、`rec.onnx`、`keys.txt` 的 SHA-256 均与内置期望值一致。

## 本机验证
- **自动化测试**：`cargo test -p core-pipeline model_mgr --lib`，8 个测试全部通过（含新增 URL 回归测试）。
- **构建与部署**：`cargo build -p app-nsh` 构建通过，`--smoke-test` 退出码 0。
- **手动验证场景**：
  1. 使用代理 `http://127.0.0.1:7897` 下载 `det.onnx` 成功（4,745,517 字节），哈希匹配。
  2. 使用代理下载 `cls.onnx`（585,532 字节）、`rec.onnx`（10,857,958 字节）、`keys.txt`（26,250 字节），哈希分别为 `e47acedf...215c`、`48fc40f2...683b`、`a1c84d9b...6492`，均符合预期。
