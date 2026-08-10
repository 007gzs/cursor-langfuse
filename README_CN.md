# cursor-langfuse

[English](README.md)

将 [Cursor](https://cursor.com) Agent Hook 事件上报到 [Langfuse](https://langfuse.com)，用于可观测与分析。基于 Rust 实现，发布为单一可执行文件。

## 功能

- 采集 Cursor Hook 事件（提示词、Agent 回复、Shell/MCP、文件读写、Tab、stop 等）
- 通过 OpenTelemetry 导出 Trace 到 Langfuse
- Fail-open：Hook 出错不会阻断 Agent（始终 `continue` / `allow`）
- 跨平台安装：Linux、macOS、Windows

## 前置条件

- 已启用 Hooks 的 [Cursor](https://cursor.com)
- Langfuse 项目（Cloud 或自建）及 API Key

## 快速安装

### Linux / macOS

```bash
curl -fsSL https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.sh | bash
```

### Windows（PowerShell）

```powershell
iex (irm https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.ps1)
```

安装脚本会：

1. 从环境变量读取 `LANGFUSE_SECRET_KEY`、`LANGFUSE_PUBLIC_KEY`、`LANGFUSE_BASE_URL`；未设置则交互输入
2. 写入 `~/.cursor/.env`
3. 下载对应平台的 Release 二进制到 `~/.cursor/bin/`
4. 合并 Hook 配置到 `~/.cursor/hooks.json`

然后**重启 Cursor**。

### 指定版本

```bash
VERSION=0.1.0 curl -fsSL https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.sh | bash
```

```powershell
$env:VERSION = "0.1.0"
iex (irm https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.ps1)
```

## 配置

必需的环境变量（也支持从 `.env` 文件加载）：

| 变量 | 说明 |
| --- | --- |
| `LANGFUSE_PUBLIC_KEY` | Langfuse Public Key |
| `LANGFUSE_SECRET_KEY` | Langfuse Secret Key |
| `LANGFUSE_BASE_URL` | API 地址（默认 `https://cloud.langfuse.com`）。别名：`LANGFUSE_HOST` |

加载优先级（高 → 低）：

1. 进程环境变量
2. 项目根目录 `.env`（workspace root，否则 cwd / 上级目录）
3. `~/.cursor/.env`

`~/.cursor/.env` 示例：

```env
LANGFUSE_PUBLIC_KEY=pk-lf-...
LANGFUSE_SECRET_KEY=sk-lf-...
LANGFUSE_BASE_URL=https://cloud.langfuse.com
```

自建 Langfuse 时，将 `LANGFUSE_BASE_URL` 设为实例地址即可（末尾斜杠可有可无）。

## 会上报哪些事件

[`hooks.json`](hooks.json) 中注册的 Hook：

| Hook | 记录内容 |
| --- | --- |
| `beforeSubmitPrompt` | 用户提示词 / 会话开始 |
| `afterAgentResponse` | Agent 回复 |
| `afterAgentThought` | Agent 思考过程 |
| `beforeShellExecution` / `afterShellExecution` | Shell 命令及结果 |
| `beforeMCPExecution` / `afterMCPExecution` | MCP 工具调用 |
| `beforeReadFile` / `afterFileEdit` | 文件读取与编辑 |
| `beforeTabFileRead` / `afterTabFileEdit` | Tab（行内补全）相关文件访问 |
| `stop` | Agent 结束 |

Trace 会按 Cursor session 与工作区聚合，便于在 Langfuse 中查看同一次对话的完整链路。

## 手动 / 本地安装

### 使用 Release 二进制

1. 从 [Releases](https://github.com/007gzs/cursor-langfuse/releases) 下载对应平台资源，例如：
   - `cursor-langfuse-{VERSION}-x86_64-unknown-linux-musl`
   - `cursor-langfuse-{VERSION}-aarch64-apple-darwin`
   - `cursor-langfuse-{VERSION}-x86_64-pc-windows-gnullvm.exe`
2. 放到 `~/.cursor/bin/cursor-langfuse`（Windows 加 `.exe`），Unix 下赋予可执行权限
3. 按上文配置 `~/.cursor/.env`
4. 将 [`hooks.json`](hooks.json) 合并进 `~/.cursor/hooks.json`（或直接跑安装脚本）
5. **仅 Windows：** 在区域设置中开启 **“使用 Unicode UTF-8 提供全球语言支持”**（设置 → 时间和语言 → 语言和区域 → 管理语言设置 → 更改系统区域设置），然后重启 Windows / Cursor。未开启时，中文等非 ASCII 内容经 Hook stdin 可能乱码或导致 JSON 解析失败。

### 从源码编译

```bash
cargo build --release
mkdir -p ~/.cursor/bin
cp target/release/cursor-langfuse ~/.cursor/bin/
chmod +x ~/.cursor/bin/cursor-langfuse
```

随后同样配置 `.env` 与 `hooks.json`。

## 验证是否生效

1. 安装后重启 Cursor
2. 进行一次会触发 Hook 的 Agent 对话（例如让它执行 Shell）
3. 打开 Langfuse 项目 → **Traces**，查找带 `cursor` 标签的会话

若缺少 Key 或网络失败，Hook 会在 stderr 打印错误，但不会阻断 Agent。

## 卸载

1. 从 `~/.cursor/hooks.json` 中删除调用 `cursor-langfuse` 的条目
2. 删除 `~/.cursor/bin/cursor-langfuse`（或 `.exe`）
3. 按需清理 `~/.cursor/.env` 中的 Langfuse 配置

## License

[MIT](LICENSE)
