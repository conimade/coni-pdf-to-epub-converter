# 问题记录：OCR 模型直连下载停滞在进度中段，无超时与断线重试

## 作者
  - DeepSeek

## 现象
- **环境**：Windows 11，NSH 桌面应用（`app-nsh`），首次下载内置 PP-OCR 模型。
- **操作步骤**：在“正在准备 OCR 模型”弹窗点击“下载模型”。
- **预期结果**：四个模型文件下载完成并校验哈希。
- **实际结果**：界面长时间停留在 `det.onnx (1/4) 1.2 MB / 4.5 MB`，不报错也不继续。

## 根因
- **核心原因**：
  1. `crates/core-pipeline/src/model_mgr.rs` 的 `download_one` 直接使用默认 `ureq::get`，没有连接/读取超时；网络静默丢包时读操作永久阻塞。
  2. 没有失败重试与断点续传逻辑：一旦连接中断或服务器忽略 Range，整个下载直接失败。
  3. 桌面应用通常无法继承 shell 中的代理环境变量，且未自动探测本机代理，直连慢时没有可用的加速路径。
- **代码定位**：`crates/core-pipeline/src/model_mgr.rs` 中的 `download_one`。
- **诊断佐证**：界面持续显示同一进度且无错误；使用本机代理 `http://127.0.0.1:7897` 下载同一 URL 成功，且 ModelScope 对 `Range` 请求返回 `206 Partial Content`。

## 修复
- **修改方案**：
  - 为下载请求增加连接超时（15s）、读/写超时（20s），避免永久卡死。
  - 每个文件最多尝试 4 次，失败后指数退避并保留 `.part` 文件，下次使用 `Range` 断点续传；若服务器忽略 Range（返回 200）则重新开始。
  - 每次重试创建新的 HTTP Agent，丢弃可能已损坏的连接池。
  - 支持通过 `CONI_OCR_PROXY`、`HTTPS_PROXY`、`HTTP_PROXY`、`ALL_PROXY`（含小写）指定代理；若均未设置且检测到本机 `127.0.0.1:7897` 代理可用，则自动使用该代理下载模型。
- **代码变更**：
  - `crates/core-pipeline/src/model_mgr.rs`：拆分 `download_one` / `download_attempt`，新增 `proxy_from_env()`。
- **边界处理**：
  - 保留已有哈希校验与原子重命名逻辑；哈希失败的 `.part` 会被删除，避免坏文件被续传。
  - 仅影响模型下载链路，不影响 EPUB 转换与已有的本地模型文件。

## 本机验证
- **自动化测试**：`cargo test -p core-pipeline model_mgr --lib`，8 个测试全部通过。
- **构建与部署**：`build.cmd 2` Release 构建通过。
- **手动验证场景**：
  1. 使用代理下载 `det.onnx`、`cls.onnx`、`rec.onnx`、`keys.txt` 成功，SHA-256 均匹配内置期望值。
  2. 验证 ModelScope `Range: bytes=100-` 返回 `206` 与 `Content-Range: bytes 100-4745516/4745517`，断点续传可用。
