# Install cursor-langfuse for Windows (PowerShell).
# Usage:
#   irm https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.ps1 | iex
#   $env:VERSION = "0.1.0"; .\install.ps1
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"

$Repo = "007gzs/cursor-langfuse"
$GitHubApi = "https://api.github.com/repos/$Repo"
$GitHubRaw = "https://raw.githubusercontent.com/$Repo"
$CursorDir = Join-Path $HOME ".cursor"
$BinDir = Join-Path $CursorDir "bin"
$EnvFile = Join-Path $CursorDir ".env"
$HooksFile = Join-Path $CursorDir "hooks.json"
$BinName = "cursor-langfuse.exe"

function Write-Info([string]$Message) {
    Write-Host "==> $Message"
}

function Get-EnvOrPrompt {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$PromptText,
        [string]$Default = ""
    )

    $value = [Environment]::GetEnvironmentVariable($Name)
    if (-not [string]::IsNullOrWhiteSpace($value)) {
        return $value
    }

    if ($Default) {
        $inputValue = Read-Host "$PromptText [$Default]"
        if ([string]::IsNullOrWhiteSpace($inputValue)) {
            $inputValue = $Default
        }
    } else {
        $inputValue = Read-Host $PromptText
    }

    if ([string]::IsNullOrWhiteSpace($inputValue)) {
        throw "$Name is required"
    }
    return $inputValue
}

function Get-Target {
    $arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
    switch ($arch) {
        "x64" { return "x86_64-pc-windows-gnullvm.exe" }
        "arm64" { return "aarch64-pc-windows-gnullvm.exe" }
        default { throw "unsupported architecture: $arch" }
    }
}

function Get-Version {
    if (-not [string]::IsNullOrWhiteSpace($env:VERSION)) {
        return $env:VERSION.TrimStart("v")
    }

    Write-Info "Fetching latest release version..."
    $release = Invoke-RestMethod -Uri "$GitHubApi/releases/latest" -Headers @{ "User-Agent" = "cursor-langfuse-install" }
    if (-not $release.tag_name) {
        throw "failed to resolve latest release version"
    }
    return $release.tag_name.TrimStart("v")
}

function Upsert-EnvFile {
    param(
        [string]$SecretKey,
        [string]$PublicKey,
        [string]$BaseUrl
    )

    New-Item -ItemType Directory -Force -Path $CursorDir | Out-Null

    $lines = @()
    if (Test-Path $EnvFile) {
        $lines = Get-Content -Path $EnvFile | Where-Object {
            $_ -notmatch '^(LANGFUSE_SECRET_KEY|LANGFUSE_PUBLIC_KEY|LANGFUSE_BASE_URL)='
        }
    }

    $lines += @(
        "LANGFUSE_SECRET_KEY=$SecretKey"
        "LANGFUSE_PUBLIC_KEY=$PublicKey"
        "LANGFUSE_BASE_URL=$BaseUrl"
    )
    Set-Content -Path $EnvFile -Value $lines -Encoding utf8
    Write-Info "Wrote $EnvFile"
}

function Get-HooksTemplate {
    param([string]$Version)

    $scriptHooks = Join-Path $PSScriptRoot "hooks.json"
    if ($PSScriptRoot -and (Test-Path $scriptHooks)) {
        return Get-Content -Raw -Path $scriptHooks
    }

    $urls = @(
        "$GitHubRaw/v$Version/hooks.json",
        "$GitHubRaw/master/hooks.json"
    )

    foreach ($url in $urls) {
        try {
            return (Invoke-WebRequest -Uri $url -UseBasicParsing -Headers @{ "User-Agent" = "cursor-langfuse-install" }).Content
        } catch {
            # try next
        }
    }
    throw "failed to download hooks.json"
}

function Convert-HookEntryToJson($Entry) {
    # Serialize one hook object without collapsing sibling array context.
    $props = @()
    foreach ($p in $Entry.PSObject.Properties) {
        $name = $p.Name
        $val = $p.Value
        if ($null -eq $val) {
            $props += "`"$name`": null"
        } elseif ($val -is [bool]) {
            $props += "`"$name`": $($val.ToString().ToLowerInvariant())"
        } elseif ($val -is [int] -or $val -is [long] -or $val -is [double]) {
            $props += "`"$name`": $val"
        } else {
            $escaped = [string]$val
            $escaped = $escaped.Replace('\', '\\').Replace('"', '\"')
            $props += "`"$name`": `"$escaped`""
        }
    }
    return "{" + ($props -join ", ") + "}"
}

function Convert-HookEntriesToJson([object[]]$Entries) {
    $parts = foreach ($entry in $Entries) {
        Convert-HookEntryToJson -Entry $entry
    }
    return "[" + ($parts -join ", ") + "]"
}

function Merge-Hooks {
    param(
        [string]$TemplateJson,
        [string]$HookCommand
    )

    $template = $TemplateJson | ConvertFrom-Json

    foreach ($event in @($template.hooks.PSObject.Properties.Name)) {
        foreach ($entry in @($template.hooks.$event)) {
            if ($entry.command -and ($entry.command -match "cursor-langfuse")) {
                $entry.command = $HookCommand
            }
        }
    }

    if (Test-Path $HooksFile) {
        $existing = Get-Content -Raw -Path $HooksFile | ConvertFrom-Json
    } else {
        $existing = [pscustomobject]@{
            version = 1
            hooks   = [pscustomobject]@{}
        }
    }

    if (-not $existing.version) {
        $existing | Add-Member -NotePropertyName version -NotePropertyValue 1 -Force
    }
    if (-not $existing.hooks) {
        $existing | Add-Member -NotePropertyName hooks -NotePropertyValue ([pscustomobject]@{}) -Force
    }

    $mergedHooks = [ordered]@{}
    $allEvents = @(
        @($existing.hooks.PSObject.Properties.Name) + @($template.hooks.PSObject.Properties.Name) |
            Select-Object -Unique
    )

    foreach ($event in $allEvents) {
        $current = @()
        if ($existing.hooks.PSObject.Properties.Name -contains $event) {
            $current = @($existing.hooks.$event)
        }

        $filtered = @(
            $current | Where-Object {
                -not ($_.command -and ($_.command -replace "\\", "/" -match "cursor-langfuse(\.exe)?$"))
            }
        )

        $incoming = @()
        if ($template.hooks.PSObject.Properties.Name -contains $event) {
            $incoming = @($template.hooks.$event)
        }

        $mergedHooks[$event] = @($filtered + $incoming)
    }

    New-Item -ItemType Directory -Force -Path $CursorDir | Out-Null

    $hookBlocks = foreach ($event in $mergedHooks.Keys) {
        $entriesJson = Convert-HookEntriesToJson -Entries $mergedHooks[$event]
        "    `"$event`": $entriesJson"
    }

    $version = 1
    if ($existing.version) { $version = $existing.version }

    $json = @(
        "{"
        "  `"version`": $version,"
        "  `"hooks`": {"
        (($hookBlocks) -join ",`n")
        "  }"
        "}"
        ""
    ) -join "`n"

    Set-Content -Path $HooksFile -Value $json -Encoding utf8
    Write-Info "Merged hooks into $HooksFile"
}

$Target = Get-Target
$HookCommand = "~/.cursor/bin/$BinName"
Write-Info "Detected target: $Target"

$SecretKey = Get-EnvOrPrompt -Name "LANGFUSE_SECRET_KEY" -PromptText "LANGFUSE_SECRET_KEY"
$PublicKey = Get-EnvOrPrompt -Name "LANGFUSE_PUBLIC_KEY" -PromptText "LANGFUSE_PUBLIC_KEY"
$BaseUrl = Get-EnvOrPrompt -Name "LANGFUSE_BASE_URL" -PromptText "LANGFUSE_BASE_URL" -Default "https://cloud.langfuse.com"

Upsert-EnvFile -SecretKey $SecretKey -PublicKey $PublicKey -BaseUrl $BaseUrl

$Version = Get-Version
Write-Info "Installing version v$Version"

New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
$Asset = "cursor-langfuse-$Version-$Target"
$Url = "https://github.com/$Repo/releases/download/v$Version/$Asset"
$Dest = Join-Path $BinDir $BinName

Write-Info "Downloading $Url"
Invoke-WebRequest -Uri $Url -OutFile $Dest -UseBasicParsing -Headers @{ "User-Agent" = "cursor-langfuse-install" }
Write-Info "Installed $Dest"

$TemplateJson = Get-HooksTemplate -Version $Version
Merge-Hooks -TemplateJson $TemplateJson -HookCommand $HookCommand

Write-Info "Done. Restart Cursor to load the new hooks."
