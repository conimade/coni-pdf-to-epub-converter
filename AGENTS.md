# AGENTS.md — 项目开发与安全通用宪章

本文件是所有 AI Coding Agents（OpenCode / Claude Code / Cursor 等）在本仓库工作的**最高优先级行为准则**。在编写、修改或删除任何代码、配置与脚本前，必须严格遵守以下条款。


## Windows Shell Rules
- Current OS is Windows , You can use ( `pwsh.exe`), if failed, then `powershell.exe`. Never generate Linux/POSIX commands (`grep`, `sed`, `awk`, `cat`, `head`, `tail`, `ls -la`, `rm -rf`, `export`, `which`).
- Prefer OpenCode built-in tools (`read`, `edit`, `write`, `glob`, `grep`) for file reading and searching instead of shell commands.
- When shell commands are needed, use native PowerShell cmdlets (`Get-Content`, `Select-String`, `Get-ChildItem`, `Remove-Item -Recurse -Force`, `$env:VAR=...`).
- all python code/script/file should using `uv` to run, if `uv` not install, install `uv` first

## PowerShell Environment Rules (`pwsh` 7+ vs. `powershell` 5.1)

1. **Check the Host Version First**
   - Always check `$PSVersionTable.PSVersion.Major` if environment behavior is uncertain.
   - `pwsh.exe` = PowerShell 7+ (.NET Core / .NET 8+).
   - `powershell.exe` = Windows PowerShell 5.1 (.NET Framework 4.x).

2. **Syntax & Operators (Do NOT use PS 7+ syntax in PS 5.1)**
   - **Ternary operator (`?:`)**: Supported in `pwsh` 7+, **syntax error** in 5.1. Use `if (...) { ... } else { ... }`.
   - **Pipeline chain operators (`&&` and `||`)**: Supported in `pwsh` 7+, **invalid** in 5.1. Use `; if ($LASTEXITCODE -eq 0) { ... }` or `-ErrorAction Stop` with `try/catch`.
   - **Null-coalescing (`??` and `??=`)**: Supported in `pwsh` 7+, **syntax error** in 5.1. Use `if ($null -eq $var) { ... }`.

3. **File Encoding (Crucial for UTF-8 & Non-ASCII Characters)**
   - **`pwsh` 7+**: Defaults to **UTF-8 without BOM** across `Out-File`, `Set-Content`, and `>`.
   - **`powershell` 5.1**: Defaults to **UTF-16 LE** (`>` / `Out-File`) or **Windows ANSI/GBK** (`Set-Content`), and reads UTF-8 files without BOM as ANSI (causing garbled text).
   - **Rule**: When writing scripts compatible with both, explicitly pass `-Encoding UTF8` (or use `[System.IO.File]::WriteAllText($path, $text, [System.Text.UTF8Encoding]::new($false))` for strict UTF-8 without BOM).

4. **Cmdlet Parameter & Behavior Differences**
   - **`Invoke-RestMethod` / `Invoke-WebRequest`**:
     - In `powershell` 5.1, `Invoke-WebRequest` uses Internet Explorer's DOM parser unless `-UseBasicParsing` is passed (which fails in headless/Server Core environments). Always include `-UseBasicParsing` if 5.1 compatibility is needed.
     - In `pwsh` 7+, HTTP errors throw an exception by default, and `-SkipHttpErrorCheck` is available (not in 5.1).
   - **`ConvertFrom-Json`**:
     - `-AsHashtable` exists in `pwsh` 7+ only; `powershell` 5.1 only outputs `PSCustomObject`.
   - **`Get-ChildItem` / `Remove-Item`**:
     - Symbolic links and junctions behave differently (`-FollowSymlink` and `-Depth` edge cases). In 5.1, `Remove-Item -Recurse` on directory junctions can traverse into target folders if not handled carefully.
   - **`Start-Process`**:
     - `-ArgumentList` in 5.1 struggles with empty strings or nested quotes compared to `pwsh` 7+.

5. **Module & Execution Policy**
   - `pwsh` 7+ and `powershell` 5.1 have **separate module paths** (`Documents\PowerShell\Modules` vs. `Documents\WindowsPowerShell\Modules`) and **separate `$PROFILE` paths**.
   - Windows-only legacy modules (like older WMI `Get-WmiObject`) are removed in `pwsh` 7+; always prefer CIM cmdlets (`Get-CimInstance`), which work in both.


---

## 1. 执行纪律与防死循环规范（Execution Rules）
- **行动优先（Action Over Deliberation）**：在调用工具前，分析思考不超过 3 句话。立即通过读取文件、运行命令或局部修改来验证假设，禁止空想。
- **拒绝分析瘫痪（No Analysis Paralysis）**：遇到存在多种实现方式的细节问题时，选择最简单、可工作的方案直接落地，通过编译器和测试结果来验证，而不是在思考中反复权衡。
- **严格循环限制（Strict Loop Limit）**：在没有产生实质性的状态变更（如修改代码、运行新测试、切换排查方向）之前，严禁重复相同的推理步骤或反复重读同一份文件。

---

## 2. 工作区导航与必读顺序（Context Navigation）
在修改任何代码前，必须按顺序检查以下项目文档（若文件存在）：
1. **需求与架构设计**：阅读 `[./docs/PRD.md ./docs/TECH_SPEC.md 或 ./README.md]`，确认业务边界与核心架构，将其作为唯一真实来源（Source of Truth）。
2. **开发与安全宪章**：阅读本文件（`./AGENTS.md`），确认数据安全红线与技术栈约束。
3. **原子化任务清单**：
   - 阅读 `./TASKS.md`，每次**仅领取 1 个未完成的 `[ ]` 任务**。完成编码并验证通过后，将其标记为 `[x]`，**执行 git commit**，再进入下一个任务。已经完成的任务移动到 archives 里面，然后从 TASKS.md 里面删除。
   - 在修复代码库中的问题后，阅读根目录下的 **[`PROBLEMS_REPORTS_SPEC.md`](./PROBLEMS_REPORTS_SPEC.md)**, 标准化地记录问题分析与修复过程。所有修复的问题都必须在 `problems/` 目录下生成对应的分析报告，以便于知识沉淀、代码审查和后续回溯。

---

## 3. 数据安全与持久化红线（最高优先级）
保障用户数据、数据库结构、配置文件及历史状态的完整性与向后兼容性是最高原则：

1. **严禁破坏性数据结构变更**：
   - 严禁使用自动清空重建数据库的配置（如 Destructive Migration、`DROP TABLE`、`TRUNCATE`）。
   - 任何数据库表结构、序列化协议或持久化格式的变更，必须编写**显式的无损增量迁移脚本（Migration）**，并为新增字段提供安全默认值。
2. **逻辑删除优先（Soft Delete）**：
   - 涉及核心业务实体的删除操作，默认采用逻辑删除（如 `is_deleted` / `deleted_at` / Tombstone 标记），严禁直接物理 `DELETE`，除非需求明确要求物理清理且具备二次确认机制。
3. **强制原子写入（Atomic Write）**：
   - 保存或更新任何本地配置文件、状态文件或数据存档时，**严禁直接打开原文件覆盖写入**（防止崩溃或断电导致文件损坏清空）。
   - 必须遵循标准原子写入流程：`写入临时文件 (.tmp) -> 刷盘校验 (fsync) -> 原子重命名覆盖原文件 (rename)`。
4. **并发与主线程安全**：
   - 文件 I/O、网络请求、大批量数据解析与重计算必须在后台线程或异步运行时执行，严禁阻塞 UI 主线程或核心渲染/事件循环。
5. **密钥与敏感信息隔离**：
   - 严禁在代码中硬编码任何 API Key、私钥、密码或 Token，严禁将敏感凭证写入日志或提交至 Git 仓库。

---

## 4. 变更前强制确认机制（Stop-and-Ask Gate）
在执行以下高风险操作前，**必须停止编码，向开发者列出影响范围与迁移/回滚方案，获得明确批准后再动手**：
1. **核心契约与 Schema 变更**：修改数据库表结构、公共 API 接口签名、跨模块/跨语言通信契约或持久化文件格式。
2. **底层存储与迁移逻辑变更**：修改数据保存、读取、序列化及版本升级的底层核心代码。
3. **批量数据操作**：编写涉及全表更新（`UPDATE`）或批量删除/清理文件（`DELETE`）的逻辑。
4. **核心工程配置变更**：修改受保护的核心目录（如 `[migrations/]`、`[scripts/]`、`[CI/CD 配置]` 等）。

---

## 5. 架构边界与技术栈约束
- **技术栈锁定**：严格遵循 `[填入项目核心技术栈，例如：后端 Go + PostgreSQL，前端 React + TypeScript]`，严禁擅自引入未经批准的重型框架、外部引擎或冲突依赖。
- **职责解耦**：保持表现层（UI/路由）、业务逻辑层与底层存储/核心引擎的边界清晰，禁止在胶水层或视图层掺杂核心业务逻辑。

---

## 6. 调试隔离与命令行操作禁令
1. **严禁污染真实数据**：
   - 编写测试代码、Mock 脚本或执行调试命令时，必须使用独立的临时目录（如 `TempDir`）或内存数据库（`:memory:`），严禁读写开发机上的真实用户数据目录。
2. **禁止破坏现场式调试**：
   - 排查 Bug 时，**严禁建议或执行清除全部应用数据、删除本地持久化目录、卸载重装等破坏现场的操作**，必须通过日志分析与无损修复解决问题。
3. **高危 Git 与代码操作禁令**：
   - **严禁执行** `git reset --hard`、`git clean -fd`、`rm -rf` 或 `git push --force`。
   - **严禁**为了绕过编译或 CI 报错而删除已有单元测试、注释断言、关闭静态检查或吞掉异常/错误。

---

## 7. 单任务原子化验证门禁（Verification Gate）
每次仅完成 1 个任务，修改完成后必须运行项目对应的自动化校验命令，全部通过后方可结束当前任务：
- **构建与类型检查**：`[填入构建命令，如 cargo check / npm run build / go build ./...]`
- **自动化测试**：`[填入测试命令，如 cargo test / npm test / pytest]`
