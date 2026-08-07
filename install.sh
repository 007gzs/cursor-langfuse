#!/usr/bin/env bash
# Install cursor-langfuse for Linux / macOS (also works under Git Bash / WSL).
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.sh | bash
#   VERSION=0.1.0 ./install.sh
set -euo pipefail

REPO="007gzs/cursor-langfuse"
GITHUB_API="https://api.github.com/repos/${REPO}"
GITHUB_RAW="https://raw.githubusercontent.com/${REPO}"
CURSOR_DIR="${HOME}/.cursor"
BIN_DIR="${CURSOR_DIR}/bin"
ENV_FILE="${CURSOR_DIR}/.env"
HOOKS_FILE="${CURSOR_DIR}/hooks.json"
BIN_NAME="cursor-langfuse"

info()  { printf '==> %s\n' "$*"; }
warn()  { printf 'warning: %s\n' "$*" >&2; }
error() { printf 'error: %s\n' "$*" >&2; exit 1; }

prompt() {
  local var_name="$1" prompt_text="$2" default="${3:-}"
  local value=""
  # Prefer /dev/tty so `curl | bash` still works.
  if [[ -n "${!var_name:-}" ]]; then
    return 0
  fi
  if [[ -n "$default" ]]; then
    printf '%s [%s]: ' "$prompt_text" "$default" >/dev/tty
  else
    printf '%s: ' "$prompt_text" >/dev/tty
  fi
  IFS= read -r value </dev/tty || true
  if [[ -z "$value" ]]; then
    value="$default"
  fi
  if [[ -z "$value" ]]; then
    error "${var_name} is required"
  fi
  printf -v "$var_name" '%s' "$value"
}

detect_target() {
  local os arch
  os="$(uname -s | tr '[:upper:]' '[:lower:]')"
  arch="$(uname -m)"

  case "$arch" in
    x86_64|amd64) arch="x86_64" ;;
    aarch64|arm64) arch="aarch64" ;;
    *) error "unsupported architecture: $arch" ;;
  esac

  case "$os" in
    linux*)
      TARGET="${arch}-unknown-linux-musl"
      HOOK_COMMAND="~/.cursor/bin/${BIN_NAME}"
      ;;
    darwin*)
      TARGET="${arch}-apple-darwin"
      HOOK_COMMAND="~/.cursor/bin/${BIN_NAME}"
      ;;
    msys*|mingw*|cygwin*)
      TARGET="${arch}-pc-windows-gnullvm.exe"
      HOOK_COMMAND="~/.cursor/bin/${BIN_NAME}.exe"
      BIN_NAME="${BIN_NAME}.exe"
      ;;
    *)
      error "unsupported OS: $(uname -s)"
      ;;
  esac
}

UA_HEADER="User-Agent: cursor-langfuse-install"

resolve_version() {
  if [[ -n "${VERSION:-}" ]]; then
    VERSION="${VERSION#v}"
    return 0
  fi
  info "Fetching latest release version..."
  local tag
  if command -v curl >/dev/null 2>&1; then
    tag="$(curl -fsSL -H "${UA_HEADER}" "${GITHUB_API}/releases/latest" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
  elif command -v wget >/dev/null 2>&1; then
    tag="$(wget -qO- --header="${UA_HEADER}" "${GITHUB_API}/releases/latest" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
  else
    error "need curl or wget to resolve latest version"
  fi
  [[ -n "$tag" ]] || error "failed to resolve latest release version"
  VERSION="${tag#v}"
}

download() {
  local url="$1" dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fL --progress-bar -H "${UA_HEADER}" -o "$dest" "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget --header="${UA_HEADER}" -O "$dest" "$url"
  else
    error "need curl or wget to download binaries"
  fi
}

upsert_env_file() {
  mkdir -p "$CURSOR_DIR"
  local tmp
  tmp="$(mktemp)"
  if [[ -f "$ENV_FILE" ]]; then
    # Drop existing keys we manage, keep the rest.
    grep -Ev '^(LANGFUSE_SECRET_KEY|LANGFUSE_PUBLIC_KEY|LANGFUSE_BASE_URL)=' "$ENV_FILE" >"$tmp" || true
  else
    : >"$tmp"
  fi
  {
    printf 'LANGFUSE_SECRET_KEY=%s\n' "$LANGFUSE_SECRET_KEY"
    printf 'LANGFUSE_PUBLIC_KEY=%s\n' "$LANGFUSE_PUBLIC_KEY"
    printf 'LANGFUSE_BASE_URL=%s\n' "$LANGFUSE_BASE_URL"
  } >>"$tmp"
  mv "$tmp" "$ENV_FILE"
  chmod 600 "$ENV_FILE" 2>/dev/null || true
  info "Wrote ${ENV_FILE}"
}

fetch_hooks_template() {
  local dest="$1"
  local script_dir
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" 2>/dev/null && pwd || true)"
  if [[ -n "$script_dir" && -f "${script_dir}/hooks.json" ]]; then
    cp "${script_dir}/hooks.json" "$dest"
    return 0
  fi
  local url="${GITHUB_RAW}/v${VERSION}/hooks.json"
  if ! download "$url" "$dest" 2>/dev/null; then
    warn "hooks.json not found for v${VERSION}, falling back to master"
    download "${GITHUB_RAW}/master/hooks.json" "$dest"
  fi
}

merge_hooks() {
  local template="$1"
  if ! command -v python3 >/dev/null 2>&1 && ! command -v python >/dev/null 2>&1; then
    error "python3 (or python) is required to merge hooks.json"
  fi
  local py
  py="$(command -v python3 || command -v python)"

  HOOK_COMMAND="$HOOK_COMMAND" HOOKS_FILE="$HOOKS_FILE" TEMPLATE="$template" \
  "$py" - <<'PY'
import json, os, re, pathlib

hook_command = os.environ["HOOK_COMMAND"]
hooks_path = pathlib.Path(os.environ["HOOKS_FILE"])
template_path = pathlib.Path(os.environ["TEMPLATE"])

with template_path.open(encoding="utf-8") as f:
    template = json.load(f)

# Adapt command paths for this platform.
for entries in template.get("hooks", {}).values():
    for entry in entries:
        if isinstance(entry, dict) and "command" in entry:
            cmd = entry["command"]
            if "cursor-langfuse" in cmd:
                entry["command"] = hook_command

if hooks_path.is_file():
    with hooks_path.open(encoding="utf-8") as f:
        existing = json.load(f)
else:
    existing = {"version": template.get("version", 1), "hooks": {}}

existing.setdefault("version", template.get("version", 1))
existing.setdefault("hooks", {})

marker = re.compile(r"cursor-langfuse(\.exe)?$")

for event, entries in template.get("hooks", {}).items():
    bucket = existing["hooks"].setdefault(event, [])
    # Remove previous cursor-langfuse entries for this event, then append adapted ones.
    bucket[:] = [
        e for e in bucket
        if not (isinstance(e, dict) and marker.search(str(e.get("command", "")).replace("\\", "/")))
    ]
    for entry in entries:
        bucket.append(entry)

hooks_path.parent.mkdir(parents=True, exist_ok=True)
with hooks_path.open("w", encoding="utf-8") as f:
    json.dump(existing, f, indent=2, ensure_ascii=False)
    f.write("\n")
print(f"Merged hooks into {hooks_path}")
PY
}

main() {
  detect_target
  info "Detected target: ${TARGET}"

  prompt LANGFUSE_SECRET_KEY "LANGFUSE_SECRET_KEY"
  prompt LANGFUSE_PUBLIC_KEY "LANGFUSE_PUBLIC_KEY"
  prompt LANGFUSE_BASE_URL "LANGFUSE_BASE_URL" "https://cloud.langfuse.com"

  upsert_env_file
  resolve_version
  info "Installing version v${VERSION}"

  mkdir -p "$BIN_DIR"
  local asset="cursor-langfuse-${VERSION}-${TARGET}"
  local url="https://github.com/${REPO}/releases/download/v${VERSION}/${asset}"
  local tmp
  tmp="$(mktemp)"
  info "Downloading ${url}"
  download "$url" "$tmp"
  install -m 755 "$tmp" "${BIN_DIR}/${BIN_NAME}"
  rm -f "$tmp"
  info "Installed ${BIN_DIR}/${BIN_NAME}"

  local hooks_tmp
  hooks_tmp="$(mktemp)"
  fetch_hooks_template "$hooks_tmp"
  merge_hooks "$hooks_tmp"
  rm -f "$hooks_tmp"

  info "Done. Restart Cursor to load the new hooks."
}

main "$@"
