# Install cursor-langfuse for Windows (PowerShell 5.1+ / PowerShell 7+).
# Usage:
#   iex (irm https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.ps1)
#   $env:VERSION = "0.1.0"; iex (irm https://raw.githubusercontent.com/007gzs/cursor-langfuse/master/install.ps1)
# Local:
#   .\install.ps1

# Enable TLS 1.2 on older Windows PowerShell (required for GitHub).
try {
    [Net.ServicePointManager]::SecurityProtocol = `
        [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {}

function Write-Info([string]$Message) {
    Write-Host "==> $Message"
}

function Get-CursorHome {
    if (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        return $env:USERPROFILE
    }
    if (-not [string]::IsNullOrWhiteSpace($env:HOME)) {
        return $env:HOME
    }
    if ($null -ne $HOME -and -not [string]::IsNullOrWhiteSpace([string]$HOME)) {
        return [string]$HOME
    }
    throw "cannot resolve user profile directory (USERPROFILE/HOME)"
}

function Get-EnvOrPrompt {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$PromptText,
        [string]$Default = ""
    )

    $value = [Environment]::GetEnvironmentVariable($Name, "Process")
    if ([string]::IsNullOrWhiteSpace($value)) {
        $value = [Environment]::GetEnvironmentVariable($Name, "User")
    }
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
    # Prefer PROCESSOR_ARCHITECTURE — available on all Windows PowerShell versions.
    $arch = $env:PROCESSOR_ARCHITECTURE
    if ([string]::IsNullOrWhiteSpace($arch)) {
        $arch = $env:PROCESSOR_ARCHITEW6432
    }
    if ([string]::IsNullOrWhiteSpace($arch)) {
        throw "cannot detect CPU architecture"
    }

    switch ($arch.ToUpperInvariant()) {
        "AMD64" { return "x86_64-pc-windows-gnullvm.exe" }
        "X86" {
            if ($env:PROCESSOR_ARCHITEW6432 -eq "AMD64") {
                return "x86_64-pc-windows-gnullvm.exe"
            }
            throw "32-bit Windows is not supported"
        }
        "ARM64" { return "aarch64-pc-windows-gnullvm.exe" }
        default { throw "unsupported architecture: $arch" }
    }
}

function Get-Version {
    param([string]$Repo)

    $versionEnv = $env:VERSION
    if (-not [string]::IsNullOrWhiteSpace($versionEnv)) {
        return $versionEnv.Trim().TrimStart("vV".ToCharArray())
    }

    Write-Info "Fetching latest release version..."
    $uri = "https://api.github.com/repos/$Repo/releases/latest"
    $release = Invoke-RestMethod -Uri $uri -Headers @{
        "User-Agent" = "cursor-langfuse-install"
        "Accept"     = "application/vnd.github+json"
    }
    if ($null -eq $release -or [string]::IsNullOrWhiteSpace([string]$release.tag_name)) {
        throw "failed to resolve latest release version"
    }
    return ([string]$release.tag_name).Trim().TrimStart("vV".ToCharArray())
}

function Upsert-EnvFile {
    param(
        [string]$EnvFile,
        [string]$CursorDir,
        [string]$SecretKey,
        [string]$PublicKey,
        [string]$BaseUrl
    )

    New-Item -ItemType Directory -Force -Path $CursorDir | Out-Null

    $lines = New-Object System.Collections.Generic.List[string]
    [void]$lines.Add("")
    if (Test-Path -LiteralPath $EnvFile) {
        Get-Content -LiteralPath $EnvFile | ForEach-Object {
            if ($_ -notmatch '^(LANGFUSE_SECRET_KEY|LANGFUSE_PUBLIC_KEY|LANGFUSE_BASE_URL)=') {
                [void]$lines.Add($_)
            }
        }
    }

    [void]$lines.Add("LANGFUSE_SECRET_KEY=$SecretKey")
    [void]$lines.Add("LANGFUSE_PUBLIC_KEY=$PublicKey")
    [void]$lines.Add("LANGFUSE_BASE_URL=$BaseUrl")
    Set-Content -LiteralPath $EnvFile -Value $lines -Encoding utf8
    Write-Info "Wrote $EnvFile"
}

function Get-HookEvents {
    return @(
        "beforeSubmitPrompt"
        "afterAgentResponse"
        "afterAgentThought"
        "beforeShellExecution"
        "afterShellExecution"
        "beforeMCPExecution"
        "afterMCPExecution"
        "beforeReadFile"
        "afterFileEdit"
        "stop"
        "preCompact"
        "beforeTabFileRead"
        "afterTabFileEdit"
    )
}

function Convert-HookEntryToJson($Entry) {
    if ($null -eq $Entry) {
        return "{}"
    }
    $props = New-Object System.Collections.Generic.List[string]
    foreach ($p in $Entry.PSObject.Properties) {
        $name = $p.Name
        $val = $p.Value
        if ($null -eq $val) {
            [void]$props.Add("`"$name`": null")
        } elseif ($val -is [bool]) {
            [void]$props.Add("`"$name`": $($val.ToString().ToLowerInvariant())")
        } elseif ($val -is [int] -or $val -is [long] -or $val -is [double] -or $val -is [decimal]) {
            [void]$props.Add("`"$name`": $val")
        } else {
            $escaped = ([string]$val).Replace('\', '\\').Replace('"', '\"')
            [void]$props.Add("`"$name`": `"$escaped`"")
        }
    }
    return "{" + ($props -join ", ") + "}"
}

function Convert-HookEntriesToJson {
    param([AllowNull()][object[]]$Entries)

    if ($null -eq $Entries) {
        $Entries = @()
    }
    $parts = New-Object System.Collections.Generic.List[string]
    foreach ($entry in @($Entries)) {
        [void]$parts.Add((Convert-HookEntryToJson -Entry $entry))
    }
    return "[" + ($parts -join ", ") + "]"
}

function Get-HookEventNames($HooksObject) {
    if ($null -eq $HooksObject) {
        return @()
    }
    return @($HooksObject.PSObject.Properties | ForEach-Object { $_.Name })
}

function Merge-Hooks {
    param(
        [string]$HookCommand,
        [string]$HooksFile,
        [string]$CursorDir
    )

    $templateEvents = Get-HookEvents
    $templateHooks = [ordered]@{}
    foreach ($event in $templateEvents) {
        $templateHooks[$event] = @(
            [pscustomobject]@{ command = $HookCommand }
        )
    }

    if (Test-Path -LiteralPath $HooksFile) {
        $raw = Get-Content -Raw -LiteralPath $HooksFile
        if ([string]::IsNullOrWhiteSpace($raw)) {
            Write-Host "warning: $HooksFile is empty; recreating"
            $existing = [pscustomobject]@{ version = 1; hooks = [pscustomobject]@{} }
        } else {
            try {
                $existing = $raw | ConvertFrom-Json
            } catch {
                Write-Host "warning: $HooksFile is invalid JSON; recreating"
                $existing = [pscustomobject]@{ version = 1; hooks = [pscustomobject]@{} }
            }
        }
    } else {
        $existing = [pscustomobject]@{ version = 1; hooks = [pscustomobject]@{} }
    }

    if ($null -eq $existing.version) {
        $existing | Add-Member -NotePropertyName version -NotePropertyValue 1 -Force
    }
    if ($null -eq $existing.hooks) {
        $existing | Add-Member -NotePropertyName hooks -NotePropertyValue ([pscustomobject]@{}) -Force
    }

    $mergedHooks = [ordered]@{}
    $allEvents = @(
        (Get-HookEventNames $existing.hooks) + $templateEvents |
            Select-Object -Unique
    )

    foreach ($event in $allEvents) {
        $current = @()
        $existingNames = Get-HookEventNames $existing.hooks
        if ($existingNames -contains $event) {
            $current = @($existing.hooks.$event)
        }

        $filtered = @(
            $current | Where-Object {
                $cmd = $null
                if ($null -ne $_ -and $_.command) {
                    $cmd = ([string]$_.command).Replace('\', '/')
                }
                -not ($cmd -and ($cmd -match "cursor-langfuse(\.exe)?$"))
            }
        )

        $incoming = @()
        if ($templateHooks.Contains($event)) {
            $incoming = @($templateHooks[$event])
        }

        $mergedHooks[$event] = @($filtered + $incoming)
    }

    New-Item -ItemType Directory -Force -Path $CursorDir | Out-Null

    $hookBlocks = New-Object System.Collections.Generic.List[string]
    foreach ($event in $mergedHooks.Keys) {
        $entriesJson = Convert-HookEntriesToJson -Entries $mergedHooks[$event]
        [void]$hookBlocks.Add("    `"$event`": $entriesJson")
    }

    $version = 1
    if ($null -ne $existing.version) {
        $version = $existing.version
    }

    $json = (
        @(
            "{"
            "  `"version`": $version,"
            "  `"hooks`": {"
            ($hookBlocks -join ",`n")
            "  }"
            "}"
            ""
        ) -join "`n"
    )

    Set-Content -LiteralPath $HooksFile -Value $json -Encoding utf8
    Write-Info "Merged hooks into $HooksFile"
}

function Test-IsAdministrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}
function Set-SystemUtf8CodePage {
    Write-Info "Setting system code page to UTF-8 (65001)"
    $regCmds = @(
        'reg add "HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\Nls\CodePage" /v ACP /t REG_SZ /d 65001 /f'
        'reg add "HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\Nls\CodePage" /v OEMCP /t REG_SZ /d 65001 /f'
        'reg add "HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\Nls\CodePage" /v MACCP /t REG_SZ /d 65001 /f'
    )
    if (Test-IsAdministrator) {
        foreach ($cmd in $regCmds) {
            cmd.exe /c $cmd | Out-Null
            if ($LASTEXITCODE -ne 0) {
                throw "failed to set system code page: $cmd (exit $LASTEXITCODE)"
            }
        }
        return
    }
    Write-Info "Not running as administrator; prompting for elevation (UAC)..."
    $joined = ($regCmds -join " & ")
    try {
        $proc = Start-Process -FilePath "cmd.exe" `
            -ArgumentList @("/c", $joined) `
            -Verb RunAs `
            -Wait `
            -PassThru
        if ($null -eq $proc -or $proc.ExitCode -ne 0) {
            $code = if ($null -eq $proc) { "unknown" } else { $proc.ExitCode }
            Write-Host "warning: failed to set system code page (exit $code); continuing install"
        }
    } catch {
        Write-Host "warning: elevation cancelled or failed; skipped system code page setting"
    }
}

function Install-CursorLangfuse {
    $ErrorActionPreference = "Stop"

    $Repo = "007gzs/cursor-langfuse"
    $UserHome = Get-CursorHome
    $CursorDir = Join-Path $UserHome ".cursor"
    $BinDir = Join-Path $CursorDir "bin"
    $EnvFile = Join-Path $CursorDir ".env"
    $HooksFile = Join-Path $CursorDir "hooks.json"
    $BinName = "cursor-langfuse.exe"

    $Target = Get-Target
    $HookCommand = Join-Path $BinDir $BinName
    Write-Info "Detected target: $Target"

    $SecretKey = Get-EnvOrPrompt -Name "LANGFUSE_SECRET_KEY" -PromptText "LANGFUSE_SECRET_KEY"
    $PublicKey = Get-EnvOrPrompt -Name "LANGFUSE_PUBLIC_KEY" -PromptText "LANGFUSE_PUBLIC_KEY"
    $BaseUrl = Get-EnvOrPrompt -Name "LANGFUSE_BASE_URL" -PromptText "LANGFUSE_BASE_URL" -Default "https://cloud.langfuse.com"

    Upsert-EnvFile -EnvFile $EnvFile -CursorDir $CursorDir `
        -SecretKey $SecretKey -PublicKey $PublicKey -BaseUrl $BaseUrl

    $Version = Get-Version -Repo $Repo
    Write-Info "Installing version v$Version"

    New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
    $Asset = "cursor-langfuse-$Version-$Target"
    $Url = "https://github.com/$Repo/releases/download/v$Version/$Asset"
    $Dest = Join-Path $BinDir $BinName

    Write-Info "Downloading $Url"
    Invoke-WebRequest -Uri $Url -OutFile $Dest -UseBasicParsing -Headers @{
        "User-Agent" = "cursor-langfuse-install"
    }
    Write-Info "Installed $Dest"

    Merge-Hooks -HookCommand $HookCommand -HooksFile $HooksFile -CursorDir $CursorDir

    Set-SystemUtf8CodePage

    Write-Info "Done. Restart Cursor to load the new hooks."
}

Install-CursorLangfuse
