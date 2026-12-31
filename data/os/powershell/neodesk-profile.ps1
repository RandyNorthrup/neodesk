# SPDX-License-Identifier: MIT
# NeoDesk OS system-wide PowerShell 7 profile (/opt/microsoft/powershell/7/profile.ps1).
# Provides native Windows-style drive letters (C:, D:, E:...) as real FileSystem PSDrives,
# clean UTF-8 output, PSReadLine history prediction, and NeoDesk Terminal OSC 7 working-directory sync.

[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

# Expose Windows CLI tools installed via `winget` / `choco` directly on PATH.
$__ndDataHome = if ($env:XDG_DATA_HOME) { $env:XDG_DATA_HOME } else { Join-Path $HOME '.local/share' }
$__ndCompatBin = Join-Path $__ndDataHome 'neodesk/compat/bin'
if ((Test-Path -LiteralPath $__ndCompatBin) -and -not (($env:PATH -split ':') -contains $__ndCompatBin)) {
    $env:PATH = "${env:PATH}:${__ndCompatBin}"
}

# Expose Homebrew with analytics disabled and bin/sbin appended at the END of PATH (#186).
$env:HOMEBREW_NO_ANALYTICS = '1'
$env:HOMEBREW_PREFIX = '/home/linuxbrew/.linuxbrew'
$env:HOMEBREW_CELLAR = '/home/linuxbrew/.linuxbrew/Cellar'
$env:HOMEBREW_REPOSITORY = '/home/linuxbrew/.linuxbrew/Homebrew'
foreach ($__ndBrewBin in @('/home/linuxbrew/.linuxbrew/bin', '/home/linuxbrew/.linuxbrew/sbin', '/usr/lib/neodesk/bin')) {
    if (-not (($env:PATH -split ':') -contains $__ndBrewBin)) {
        $env:PATH = "${env:PATH}:${__ndBrewBin}"
    }
}

function Sync-NeoDeskDrives {
    <#
    .SYNOPSIS
        Synchronizes NeoDesk OS mounted drive letters (C:..Z:) into PowerShell FileSystem PSDrives.
    #>
    [CmdletBinding()]
    param()

    if (-not (Get-PSDrive -Name 'C' -ErrorAction SilentlyContinue)) {
        New-PSDrive -Name 'C' -PSProvider FileSystem -Root '/' -Scope Global -ErrorAction SilentlyContinue | Out-Null
    }
    $runtimeDir = if ($env:XDG_RUNTIME_DIR) { $env:XDG_RUNTIME_DIR } else { "/run/user/$(& /usr/bin/id -u)" }
    $drivesDir = Join-Path $runtimeDir 'neodesk/drives'
    if (Test-Path -LiteralPath $drivesDir) {
        Get-ChildItem -LiteralPath $drivesDir -ErrorAction SilentlyContinue | ForEach-Object {
            $letter = $_.Name.ToUpperInvariant()
            if ($letter -match '^[C-Z]$') {
                $target = $_.ResolvedTarget
                if (-not $target) {
                    $target = (Get-Item -LiteralPath $_.FullName -ErrorAction SilentlyContinue).Target
                }
                if ($target -and (Test-Path -LiteralPath $target)) {
                    $existing = Get-PSDrive -Name $letter -ErrorAction SilentlyContinue
                    if (-not $existing) {
                        New-PSDrive -Name $letter -PSProvider FileSystem -Root $target -Scope Global -ErrorAction SilentlyContinue | Out-Null
                    }
                }
            }
        }
    }
}

function drives {
    <#
    .SYNOPSIS
        List mounted NeoDesk OS drive letters and refresh PowerShell PSDrives.
    #>
    Sync-NeoDeskDrives
    if (Get-Command neodesk -ErrorAction SilentlyContinue) {
        & neodesk drives list
    } else {
        Get-PSDrive -PSProvider FileSystem | Select-Object Name, Root, DisplayRoot
    }
}

# Register C:..Z: drive letters as real FileSystem PSDrives + direct switch functions (`C:`, `D:`, etc.).
Sync-NeoDeskDrives
foreach ($code in [int][char]'C'..[int][char]'Z') {
    $letter = [char]$code
    $driveName = "$letter"
    Set-Item -Path "Function:Global:${driveName}:" -Value ([scriptblock]::Create(@"
Sync-NeoDeskDrives
if (Get-PSDrive -Name '$driveName' -ErrorAction SilentlyContinue) {
    Set-Location '${driveName}:/'
} else {
    Write-Error "neodesk: drive ${driveName}: is not mounted (run 'drives' to see mounted drives)"
}
"@)) -ErrorAction SilentlyContinue
}

# Interactive TTY enhancements (never alter non-interactive scripts or piped commands).
if ($Host.Name -eq 'ConsoleHost' -and -not [Console]::IsInputRedirected -and -not [Console]::IsOutputRedirected) {
    if (Get-Module -Name PSReadLine -ListAvailable -ErrorAction SilentlyContinue) {
        Import-Module PSReadLine -ErrorAction SilentlyContinue
        Set-PSReadLineOption -PredictionSource History -ErrorAction SilentlyContinue
        Set-PSReadLineOption -BellStyle None -ErrorAction SilentlyContinue
    }

    function Global:prompt {
        $loc = $executionContext.SessionState.Path.CurrentLocation
        $fsPath = $loc.ProviderPath
        $hostName = [System.Net.Dns]::GetHostName()
        # Emit OSC 7 so NeoDesk Terminal inherits the active folder on new tabs.
        $osc7 = "$([char]27)]7;file://${hostName}${fsPath}$([char]7)"
        $oscTitle = "$([char]27)]0;PowerShell — ${loc}$([char]7)"
        return "${osc7}${oscTitle}PS ${loc}$('>' * ($nestedPromptLevel + 1)) "
    }
}
