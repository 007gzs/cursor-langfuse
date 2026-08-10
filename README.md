# cursor-langfuse

[中文](README_CN.md)

Send [Cursor](https://cursor.com) agent hook events to [Langfuse](https://langfuse.com) for observability. Implemented in Rust and shipped as a single binary.

## Features

- Captures Cursor hook events (prompts, agent responses, shell/MCP calls, file edits, Tab, stop, …)
- Exports traces to Langfuse via OpenTelemetry
- Fail-open: hook errors never block the agent (`continue` / `allow`)
- Cross-platform install: Linux, macOS, Windows

## Requirements

- [Cursor](https://cursor.com) with Hooks enabled
- A Langfuse project (Cloud or self-hosted) and API keys

## Quick install

### Linux / macOS

```bash
curl -fsSL https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.sh | bash
```

### Windows (PowerShell)

```powershell
iex (irm https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.ps1)
```

The installer will:

1. Read `LANGFUSE_SECRET_KEY`, `LANGFUSE_PUBLIC_KEY`, and `LANGFUSE_BASE_URL` from the environment, or prompt if missing
2. Write them to `~/.cursor/.env`
3. Download the matching release binary into `~/.cursor/bin/`
4. Merge hook entries into `~/.cursor/hooks.json`

Then **restart Cursor**.

### Pin a version

```bash
VERSION=0.1.0 curl -fsSL https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.sh | bash
```

```powershell
$env:VERSION = "0.1.0"
iex (irm https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.ps1)
```

## Configuration

Required environment variables (also accepted via `.env` files):

| Variable | Description |
| --- | --- |
| `LANGFUSE_PUBLIC_KEY` | Langfuse public key |
| `LANGFUSE_SECRET_KEY` | Langfuse secret key |
| `LANGFUSE_BASE_URL` | API base URL (default: `https://cloud.langfuse.com`). Alias: `LANGFUSE_HOST` |

Load order (highest → lowest priority):

1. Process environment variables
2. Project root `.env` (workspace root, else cwd / parent)
3. `~/.cursor/.env`

Example `~/.cursor/.env`:

```env
LANGFUSE_PUBLIC_KEY=pk-lf-...
LANGFUSE_SECRET_KEY=sk-lf-...
LANGFUSE_BASE_URL=https://cloud.langfuse.com
```

For self-hosted Langfuse, set `LANGFUSE_BASE_URL` to your instance URL (no trailing slash required).

## What gets traced

Hooks registered in [`hooks.json`](hooks.json):

| Hook | What is recorded |
| --- | --- |
| `beforeSubmitPrompt` | User prompt / conversation start |
| `afterAgentResponse` | Agent reply |
| `afterAgentThought` | Agent reasoning |
| `beforeShellExecution` / `afterShellExecution` | Shell commands and results |
| `beforeMCPExecution` / `afterMCPExecution` | MCP tool calls |
| `beforeReadFile` / `afterFileEdit` | File reads and edits |
| `beforeTabFileRead` / `afterTabFileEdit` | Tab (inline) file access |
| `stop` | Agent completion |

Traces are grouped by Cursor session and workspace so related hook events show up together in Langfuse.

## Manual / local install

### From release binary

1. Download the asset for your platform from [Releases](https://github.com/007gzs/cursor-langfuse/releases), for example:
   - `cursor-langfuse-{VERSION}-x86_64-unknown-linux-musl`
   - `cursor-langfuse-{VERSION}-aarch64-apple-darwin`
   - `cursor-langfuse-{VERSION}-x86_64-pc-windows-gnullvm.exe`
2. Place it at `~/.cursor/bin/cursor-langfuse` (add `.exe` on Windows) and make it executable on Unix
3. Configure `~/.cursor/.env` as above
4. Merge [`hooks.json`](hooks.json) into `~/.cursor/hooks.json` (or run the install script)
5. **Windows only:** enable **Beta: Use Unicode UTF-8 for worldwide language support** (Settings → Time & language → Language & region → Administrative language settings → Change system locale), then restart Windows / Cursor. Without this, non-ASCII text in hook stdin can be corrupted on Chinese (and other non-UTF-8) locales.

### Build from source

```bash
cargo build --release
mkdir -p ~/.cursor/bin
cp target/release/cursor-langfuse ~/.cursor/bin/
chmod +x ~/.cursor/bin/cursor-langfuse
```

Then configure `.env` and `hooks.json` the same way.

## Verify

1. Restart Cursor after install
2. Run an agent chat that triggers hooks (e.g. ask something that uses the shell)
3. Open your Langfuse project → **Traces** and look for sessions tagged with `cursor`

If keys are missing or the network fails, the hook prints an error to stderr and still allows the agent to continue.

## Uninstall

1. Remove hook entries that run `cursor-langfuse` from `~/.cursor/hooks.json`
2. Delete `~/.cursor/bin/cursor-langfuse` (or `.exe`)
3. Optionally remove Langfuse keys from `~/.cursor/.env`

## License

[MIT](LICENSE)
