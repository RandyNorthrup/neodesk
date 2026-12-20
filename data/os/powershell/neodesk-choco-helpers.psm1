# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
#
# NeoDesk OS Native Chocolatey PowerShell Helper Module (/usr/share/neodesk/os/neodesk-choco-helpers.psm1)
#
# Loaded automatically by NeoDesk's native `choco` package engine when executing real upstream
# Chocolatey `tools/chocolateyInstall.ps1` scripts under PowerShell 7 (`/usr/bin/pwsh`).
# Downloads payloads with real cryptographic hash verification (SHA-256 / SHA-512 / SHA-1 / MD5),
# extracts archives cleanly, and emits a structured JSON execution plan (`$env:NEODESK_CHOCO_PLAN_OUT`)
# so `neodesk-compat` runs installers headlessly inside isolated Wine 11 prefixes and registers
# desktop entries, icons, and PATH shims natively.

$script:NeoDeskChocoActions = [System.Collections.Generic.List[hashtable]]::new()

function Write-NeoDeskChocoPlan {
    $outPath = $env:NEODESK_CHOCO_PLAN_OUT
    if (-not $outPath) { return }
    $payload = @{
        actions = @($script:NeoDeskChocoActions)
    }
    $json = $payload | ConvertTo-Json -Depth 8
    $dir = Split-Path -Parent $outPath
    if ($dir -and -not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    [System.IO.File]::WriteAllText($outPath, $json, [System.Text.UTF8Encoding]::new($false))
}

function Add-NeoDeskChocoAction {
    param([hashtable]$Action)
    $script:NeoDeskChocoActions.Add($Action)
    Write-NeoDeskChocoPlan
}

function Resolve-NeoDeskPath {
    param([string]$RawPath)
    if ([string]::IsNullOrWhiteSpace($RawPath)) { return $RawPath }
    $p = $RawPath.Replace('\', '/')
    # Translate synthetic Windows drive roots inside our prefix when scripts construct C:\tools or C:\Program Files paths.
    if ($p -match '^[Cc]:/(.*)$') {
        $sub = $Matches[1]
        if ($env:NEODESK_DRIVE_C) {
            return (Join-Path $env:NEODESK_DRIVE_C $sub)
        }
    }
    return $p
}

function Get-OSArchitectureWidth {
    param(
        [Parameter(Position = 0)]
        [object]$Compare = $null
    )
    if ($null -ne $Compare -and "$Compare" -ne '') {
        $n = 0
        if ([int]::TryParse("$Compare", [ref]$n)) { return ($n -eq 64) }
        return ("$Compare" -match '64')
    }
    return 64
}

function Get-ProcessorBits {
    param(
        [Parameter(Position = 0)]
        [int]$Compare = 0
    )
    if ($Compare -gt 0) { return ($Compare -eq 64) }
    return 64
}

function Get-OSBitness {
    param([int]$Compare = 0)
    return (Get-OSArchitectureWidth -Compare $Compare)
}

function Get-OSVersion {
    return [version]'10.0.19045'
}

function Get-OSName {
    return 'Windows 10'
}

function Test-ProcessAdminRights {
    return $true
}

function Assert-Elevation {
    return
}

function Get-ToolsLocation {
    if ($env:ChocolateyToolsLocation) {
        if (-not (Test-Path -LiteralPath $env:ChocolateyToolsLocation)) {
            New-Item -ItemType Directory -Path $env:ChocolateyToolsLocation -Force | Out-Null
        }
        return $env:ChocolateyToolsLocation
    }
    if ($env:NEODESK_DRIVE_C) {
        $tools = Join-Path $env:NEODESK_DRIVE_C 'tools'
        if (-not (Test-Path -LiteralPath $tools)) {
            New-Item -ItemType Directory -Path $tools -Force | Out-Null
        }
        return $tools
    }
    return '/tmp/neodesk-choco-tools'
}

function Get-BinRoot {
    return (Get-ToolsLocation)
}

function Get-ChocolateyPath {
    param(
        [string]$PathType = 'InstallPath'
    )
    switch ($PathType) {
        'PackagePath' { return $env:chocolateyPackageFolder }
        default {
            if ($env:ChocolateyInstall) { return $env:ChocolateyInstall }
            return (Get-ToolsLocation)
        }
    }
}

function Get-PackageParameters {
    param(
        [string]$Parameters = $env:chocolateyPackageParameters,
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $result = @{}
    if ([string]::IsNullOrWhiteSpace($Parameters)) { return $result }
    $matches = [regex]::Matches($Parameters, '/([A-Za-z0-9_\-\.]+)(?:[:=](?:"([^"]*)"|''([^'']*)''|([^\s/]+)))?')
    foreach ($m in $matches) {
        $key = $m.Groups[1].Value
        $val = $null
        for ($i = 2; $i -le 4; $i++) {
            if ($m.Groups[$i].Success) {
                $val = $m.Groups[$i].Value
                break
            }
        }
        if ($null -eq $val) { $result[$key] = $true } else { $result[$key] = $val }
    }
    return $result
}

function Get-PackageParametersBuiltIn {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
    return (Get-PackageParameters)
}

function Get-UninstallRegistryKey {
    param(
        [Alias('SoftwareName')]
        [string]$Name = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    return @()
}

function Get-AppInstallLocation {
    param(
        [string]$AppNamePattern = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    if (-not $AppNamePattern -or -not $env:NEODESK_DRIVE_C) { return $null }
    $wild = if ($AppNamePattern.Contains('*') -or $AppNamePattern.Contains('?')) { $AppNamePattern } else { "*$AppNamePattern*" }
    foreach ($sub in @('Program Files', 'Program Files (x86)', 'tools')) {
        $root = Join-Path $env:NEODESK_DRIVE_C $sub
        if (Test-Path -LiteralPath $root) {
            $hit = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -like $wild } |
                Select-Object -First 1
            if ($hit) { return $hit.FullName }
        }
    }
    return $null
}

function Split-NeoDeskWinArgs {
    param([string]$Raw)
    $tokens = [System.Collections.Generic.List[string]]::new()
    if ([string]::IsNullOrWhiteSpace($Raw)) { return $tokens }
    $cur = [System.Text.StringBuilder]::new()
    $quote = [char]0
    foreach ($ch in $Raw.ToCharArray()) {
        if ($quote -ne [char]0) {
            if ($ch -eq $quote) { $quote = [char]0 }
            else { $null = $cur.Append($ch) }
        } elseif ($ch -eq '"' -or $ch -eq "'") {
            $quote = $ch
        } elseif ([char]::IsWhiteSpace($ch)) {
            if ($cur.Length -gt 0) {
                $tokens.Add($cur.ToString())
                $null = $cur.Clear()
            }
        } else {
            $null = $cur.Append($ch)
        }
    }
    if ($cur.Length -gt 0) { $tokens.Add($cur.ToString()) }
    return $tokens
}

function Normalize-NeoDeskArgs {
    param([object]$RawArgs)
    if ($null -eq $RawArgs) { return '' }
    if ($RawArgs -is [System.Array]) {
        $parts = foreach ($item in $RawArgs) {
            $s = [string]$item
            if ($s -match '\s' -and -not ($s.StartsWith('"') -and $s.EndsWith('"'))) { "`"$s`"" } else { $s }
        }
        return ($parts -join ' ')
    }
    return [string]$RawArgs
}

function Invoke-NeoDeskWineInstaller {
    param(
        [string]$InstallerPath,
        [string]$FileType = 'exe',
        [object]$SilentArgs = '',
        [int[]]$ValidExitCodes = @(0, 3010, 1641)
    )
    if (-not $env:NEODESK_WINEPREFIX -or -not (Test-Path -LiteralPath $InstallerPath)) {
        return $false
    }
    $ext = $FileType.TrimStart('.').ToLowerInvariant()
    $isMsi = ($ext -eq 'msi') -or $InstallerPath.ToLowerInvariant().EndsWith('.msi')
    $silentText = Normalize-NeoDeskArgs $SilentArgs
    $parsedArgs = Split-NeoDeskWinArgs $silentText

    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = '/usr/bin/wine'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.WorkingDirectory = (Split-Path -Parent $InstallerPath)
    $null = $psi.Environment.Remove('DISPLAY')
    if (-not [string]::IsNullOrWhiteSpace($env:WAYLAND_DISPLAY)) {
        $psi.Environment['WAYLAND_DISPLAY'] = $env:WAYLAND_DISPLAY
    } else {
        $null = $psi.Environment.Remove('WAYLAND_DISPLAY')
    }
    $null = $psi.Environment.Remove('WAYLAND_SOCKET')
    $psi.Environment['WINEPREFIX'] = $env:NEODESK_WINEPREFIX
    $psi.Environment['WINEDEBUG'] = '-all'
    $psi.Environment['WINEDLLOVERRIDES'] = 'mscoree,mshtml,winemenubuilder.exe='
    $psi.Environment['NEODESK_FAST_DIRCACHE'] = '1'
    $psi.Environment['NEODESK_FAST_REGCACHE'] = '1'
    $psi.Environment['NEODESK_VIRTUAL_THP'] = '1'

    if ($isMsi) {
        $winPath = 'Z:' + $InstallerPath.Replace('/', '\')
        $psi.ArgumentList.Add('msiexec')
        $psi.ArgumentList.Add('/i')
        $psi.ArgumentList.Add($winPath)
        $hasQuiet = $false
        $hasNoRestart = $false
        foreach ($tok in $parsedArgs) {
            if ($tok -ieq '/i' -or $tok.ToLowerInvariant().EndsWith('.msi')) { continue }
            if ($tok.ToLowerInvariant().StartsWith('/q')) { $hasQuiet = $true }
            if ($tok -ieq '/norestart') { $hasNoRestart = $true }
            $psi.ArgumentList.Add($tok)
        }
        if (-not $hasQuiet) { $psi.ArgumentList.Add('/qn') }
        if (-not $hasNoRestart) { $psi.ArgumentList.Add('/norestart') }
    } else {
        $psi.ArgumentList.Add($InstallerPath)
        if ($parsedArgs.Count -gt 0) {
            foreach ($tok in $parsedArgs) {
                if ($tok.StartsWith('/') -and (Test-Path -LiteralPath $tok)) {
                    $psi.ArgumentList.Add('Z:' + $tok.Replace('/', '\'))
                } else {
                    $psi.ArgumentList.Add($tok)
                }
            }
        } else {
            $psi.ArgumentList.Add('/S')
        }
    }

    $proc = [System.Diagnostics.Process]::Start($psi)
    if ($proc) {
        $proc.BeginOutputReadLine()
        $proc.BeginErrorReadLine()
        if (-not $proc.WaitForExit(150000)) {
            try { $proc.Kill($true) } catch {}
        }
        $proc.Dispose()
    }

    # Wait briefly for two-stage child installers (Inno/NSIS/MSI) to flush Program Files before
    # returning so subsequent Get-AppInstallLocation / Install-BinFile calls see the installed files!
    if (Test-Path -LiteralPath '/usr/bin/wineserver') {
        $wsi = [System.Diagnostics.ProcessStartInfo]::new()
        $wsi.FileName = '/usr/bin/wineserver'
        $wsi.ArgumentList.Add('-w')
        $wsi.UseShellExecute = $false
        $wsi.Environment['WINEPREFIX'] = $env:NEODESK_WINEPREFIX
        $wp = [System.Diagnostics.Process]::Start($wsi)
        if ($wp) {
            if (-not $wp.WaitForExit(12000)) {
                try { $wp.Kill($true) } catch {}
            }
            $wp.Dispose()
        }
    }
    return $true
}

function Get-ChecksumValid {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$File,
        [Parameter(Position = 1)]
        [string]$Checksum = '',
        [Parameter(Position = 2)]
        [string]$ChecksumType = 'sha256',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $resolved = Resolve-NeoDeskPath $File
    if ([string]::IsNullOrWhiteSpace($Checksum)) { return $true }
    $alg = switch ($ChecksumType.ToLowerInvariant()) {
        'md5' { 'MD5' }
        'sha1' { 'SHA1' }
        'sha384' { 'SHA384' }
        'sha512' { 'SHA512' }
        default { 'SHA256' }
    }
    $actual = (Get-FileHash -LiteralPath $resolved -Algorithm $alg).Hash.ToLowerInvariant()
    $expected = $Checksum.Trim().ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "Checksum mismatch for ${resolved}: expected $alg $expected, got $actual"
    }
    return $true
}

function Get-WebFileName {
    param(
        [string]$Url,
        [string]$DefaultName = 'download.bin',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    try {
        $uri = [System.Uri]$Url
        $seg = [System.IO.Path]::GetFileName($uri.AbsolutePath)
        if (-not [string]::IsNullOrWhiteSpace($seg) -and $seg -ne '/') {
            return ([System.Uri]::UnescapeDataString($seg))
        }
    } catch {}
    return $DefaultName
}

function Get-ChocolateyWebFile {
    param(
        [Parameter(Position = 0)]
        [string]$PackageName = $env:chocolateyPackageName,
        [Parameter(Position = 1)]
        [string]$FileFullPath = '',
        [Parameter(Position = 2)]
        [string]$Url = '',
        [Alias('Url64')]
        [Parameter(Position = 3)]
        [string]$Url64bit = '',
        [string]$Checksum = '',
        [string]$ChecksumType = 'sha256',
        [string]$Checksum64 = '',
        [string]$ChecksumType64 = '',
        [hashtable]$Options = @{},
        [switch]$GetOriginalFileName,
        [switch]$ForceDownload,
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $chosenUrl = if (-not [string]::IsNullOrWhiteSpace($Url64bit)) { $Url64bit } else { $Url }
    $chosenChecksum = if (-not [string]::IsNullOrWhiteSpace($Url64bit) -and -not [string]::IsNullOrWhiteSpace($Checksum64)) {
        $Checksum64
    } else {
        $Checksum
    }
    $chosenType = if (-not [string]::IsNullOrWhiteSpace($Url64bit) -and -not [string]::IsNullOrWhiteSpace($ChecksumType64)) {
        $ChecksumType64
    } elseif (-not [string]::IsNullOrWhiteSpace($ChecksumType)) {
        $ChecksumType
    } else {
        'sha256'
    }
    if ([string]::IsNullOrWhiteSpace($chosenUrl)) {
        throw "Get-ChocolateyWebFile called for '$PackageName' with no download URL"
    }

    $dest = Resolve-NeoDeskPath $FileFullPath
    if ([string]::IsNullOrWhiteSpace($dest)) {
        $tempDir = if ($env:TEMP) { $env:TEMP } else { '/tmp' }
        $fname = Get-WebFileName -Url $chosenUrl -DefaultName "${PackageName}.bin"
        $dest = Join-Path $tempDir $fname
    } elseif ($dest.EndsWith('/.exe')) {
        $dest = Join-Path (Split-Path -Parent $dest) "${PackageName}.exe"
    } elseif (Test-Path -LiteralPath $dest -PathType Container) {
        $fname = Get-WebFileName -Url $chosenUrl -DefaultName "${PackageName}.bin"
        $dest = Join-Path $dest $fname
    }

    $parent = Split-Path -Parent $dest
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }

    $curlArgs = @(
        '-fsSL', '--retry', '3', '--retry-delay', '1',
        '--connect-timeout', '20', '--max-time', '300',
        '-A', 'Chocolatey Command Line',
        '-o', $dest
    )
    if ($Options -and $Options.ContainsKey('Headers') -and $Options['Headers'] -is [hashtable]) {
        foreach ($kv in $Options['Headers'].GetEnumerator()) {
            $curlArgs += @('-H', "$($kv.Key): $($kv.Value)")
        }
    }
    $curlArgs += $chosenUrl

    & /usr/bin/curl @curlArgs
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $dest)) {
        throw "Failed to download $chosenUrl (curl exit $LASTEXITCODE)"
    }

    $verified = $false
    if (-not [string]::IsNullOrWhiteSpace($chosenChecksum)) {
        $null = Get-ChecksumValid -File $dest -Checksum $chosenChecksum -ChecksumType $chosenType
        $verified = $true
    }

    Add-NeoDeskChocoAction @{
        kind              = 'web_file'
        file_path         = $dest
        url               = $chosenUrl
        checksum_verified = $verified
    }
    return $dest
}

function Get-ChocolateyUnzip {
    param(
        [Parameter(Position = 0)]
        [Alias('File')]
        [string]$FileFullPath = '',
        [Parameter(Position = 1)]
        [Alias('UnzipLocation')]
        [string]$Destination = '',
        [string]$SpecificFolder = '',
        [string]$PackageName = $env:chocolateyPackageName,
        [Alias('File64')]
        [string]$FileFullPath64 = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $src = if (-not [string]::IsNullOrWhiteSpace($FileFullPath64)) { $FileFullPath64 } else { $FileFullPath }
    $src = Resolve-NeoDeskPath $src
    if ([string]::IsNullOrWhiteSpace($Destination)) {
        $Destination = Join-Path (Get-ToolsLocation) $PackageName
    }
    $dst = Resolve-NeoDeskPath $Destination
    if (-not (Test-Path -LiteralPath $dst)) {
        New-Item -ItemType Directory -Path $dst -Force | Out-Null
    }
    if (-not (Test-Path -LiteralPath $src)) {
        throw "Get-ChocolateyUnzip: archive not found at '$src'"
    }

    $lower = $src.ToLowerInvariant()
    $extracted = $false
    if ($lower.EndsWith('.7z') -or $lower.EndsWith('.exe')) {
        if (Test-Path -LiteralPath '/usr/bin/7z') {
            & /usr/bin/7z x -y "-o$dst" $src *> $null
            if ($LASTEXITCODE -eq 0) { $extracted = $true }
        }
    }
    if (-not $extracted -and (Test-Path -LiteralPath '/usr/bin/bsdtar')) {
        & /usr/bin/bsdtar -xf $src -C $dst *> $null
        if ($LASTEXITCODE -eq 0) { $extracted = $true }
    }
    if (-not $extracted -and (Test-Path -LiteralPath '/usr/bin/unzip')) {
        & /usr/bin/unzip -oq $src -d $dst *> $null
        if ($LASTEXITCODE -eq 0) { $extracted = $true }
    }
    if (-not $extracted -and (Test-Path -LiteralPath '/usr/bin/7z')) {
        & /usr/bin/7z x -y "-o$dst" $src *> $null
        if ($LASTEXITCODE -eq 0) { $extracted = $true }
    }
    if (-not $extracted) {
        throw "Failed to extract archive '$src' into '$dst'"
    }

    Add-NeoDeskChocoAction @{
        kind              = 'zip_extracted'
        file_path         = $src
        destination       = $dst
        checksum_verified = $false
    }
    return $dst
}

function Install-ChocolateyZipPackage {
    param(
        [Parameter(Position = 0)]
        [string]$PackageName = $env:chocolateyPackageName,
        [Parameter(Position = 1)]
        [string]$Url = '',
        [Parameter(Position = 2)]
        [string]$UnzipLocation = '',
        [Alias('Url64')]
        [Parameter(Position = 3)]
        [string]$Url64bit = '',
        [string]$SpecificFolder = '',
        [string]$Checksum = '',
        [string]$ChecksumType = 'sha256',
        [string]$Checksum64 = '',
        [string]$ChecksumType64 = '',
        [hashtable]$Options = @{},
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $chosenUrl = if (-not [string]::IsNullOrWhiteSpace($Url64bit)) { $Url64bit } else { $Url }
    $tempDir = if ($env:TEMP) { $env:TEMP } else { '/tmp' }
    $fname = Get-WebFileName -Url $chosenUrl -DefaultName "${PackageName}.zip"
    if ($fname -notmatch '\.(zip|7z|gz|xz|bz2|tar|tgz)$') {
        $fname = "${fname}.zip"
    }
    $archivePath = Join-Path $tempDir $fname

    $dl = Get-ChocolateyWebFile -PackageName $PackageName -FileFullPath $archivePath `
        -Url $Url -Url64bit $Url64bit `
        -Checksum $Checksum -ChecksumType $ChecksumType `
        -Checksum64 $Checksum64 -ChecksumType64 $ChecksumType64 -Options $Options

    if ([string]::IsNullOrWhiteSpace($UnzipLocation)) {
        $UnzipLocation = Join-Path (Get-ToolsLocation) $PackageName
    }
    $dst = Get-ChocolateyUnzip -FileFullPath $dl -Destination $UnzipLocation -SpecificFolder $SpecificFolder -PackageName $PackageName
    return $dst
}

function Install-ChocolateyPackage {
    param(
        [Parameter(Position = 0)]
        [string]$PackageName = $env:chocolateyPackageName,
        [Alias('InstallerType')]
        [Parameter(Position = 1)]
        [string]$FileType = 'exe',
        [Parameter(Position = 2)]
        [object]$SilentArgs = '',
        [Parameter(Position = 3)]
        [string]$Url = '',
        [Alias('Url64')]
        [Parameter(Position = 4)]
        [string]$Url64bit = '',
        [int[]]$ValidExitCodes = @(0, 3010, 1641),
        [string]$Checksum = '',
        [string]$ChecksumType = 'sha256',
        [string]$Checksum64 = '',
        [string]$ChecksumType64 = '',
        [hashtable]$Options = @{},
        [string]$SoftwareName = '',
        [switch]$UseOnlyPackageSilentArguments,
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $chosenUrl = if (-not [string]::IsNullOrWhiteSpace($Url64bit)) { $Url64bit } else { $Url }
    $tempDir = if ($env:TEMP) { $env:TEMP } else { '/tmp' }
    $ext = if ([string]::IsNullOrWhiteSpace($FileType)) { 'exe' } else { $FileType.TrimStart('.').ToLowerInvariant() }
    $fname = Get-WebFileName -Url $chosenUrl -DefaultName "${PackageName}-setup.${ext}"
    if (-not $fname.ToLowerInvariant().EndsWith(".${ext}") -and ($ext -eq 'msi' -or $ext -eq 'exe')) {
        $fname = "${fname}.${ext}"
    }
    $dlPath = Join-Path $tempDir $fname

    $dl = Get-ChocolateyWebFile -PackageName $PackageName -FileFullPath $dlPath `
        -Url $Url -Url64bit $Url64bit `
        -Checksum $Checksum -ChecksumType $ChecksumType `
        -Checksum64 $Checksum64 -ChecksumType64 $ChecksumType64 -Options $Options

    $verified = (-not [string]::IsNullOrWhiteSpace($Checksum64)) -or (-not [string]::IsNullOrWhiteSpace($Checksum))
    $silentStr = Normalize-NeoDeskArgs $SilentArgs
    $ranInline = Invoke-NeoDeskWineInstaller -InstallerPath $dl -FileType $ext -SilentArgs $silentStr -ValidExitCodes $ValidExitCodes
    Add-NeoDeskChocoAction @{
        kind              = if ($ranInline) { 'installed_inline' } else { 'install_package' }
        name              = $PackageName
        file_path         = $dl
        file_type         = $ext
        silent_args       = $silentStr
        url               = $chosenUrl
        checksum_verified = $verified
        valid_exit_codes  = @($ValidExitCodes)
    }
}

function Install-ChocolateyInstallPackage {
    param(
        [Parameter(Position = 0)]
        [string]$PackageName = $env:chocolateyPackageName,
        [Alias('InstallerType')]
        [Parameter(Position = 1)]
        [string]$FileType = 'exe',
        [Parameter(Position = 2)]
        [object]$SilentArgs = '',
        [Alias('FileFullPath')]
        [Parameter(Position = 3)]
        [string]$File = '',
        [Alias('File64bit', 'FileFullPath64')]
        [Parameter(Position = 4)]
        [string]$File64 = '',
        [int[]]$ValidExitCodes = @(0, 3010, 1641),
        [string]$SoftwareName = '',
        [switch]$UseOnlyPackageSilentArguments,
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $chosen = if (-not [string]::IsNullOrWhiteSpace($File64)) { $File64 } else { $File }
    $resolved = Resolve-NeoDeskPath $chosen
    $ext = if ([string]::IsNullOrWhiteSpace($FileType)) {
        if ($resolved.ToLowerInvariant().EndsWith('.msi')) { 'msi' } else { 'exe' }
    } else {
        $FileType.TrimStart('.').ToLowerInvariant()
    }
    $silentStr = Normalize-NeoDeskArgs $SilentArgs
    $ranInline = Invoke-NeoDeskWineInstaller -InstallerPath $resolved -FileType $ext -SilentArgs $silentStr -ValidExitCodes $ValidExitCodes
    Add-NeoDeskChocoAction @{
        kind              = if ($ranInline) { 'installed_inline' } else { 'install_local' }
        name              = $PackageName
        file_path         = $resolved
        file_type         = $ext
        silent_args       = $silentStr
        checksum_verified = $false
        valid_exit_codes  = @($ValidExitCodes)
    }
}

function Install-BinFile {
    param(
        [Parameter(Position = 0)]
        [string]$Name = '',
        [Parameter(Position = 1)]
        [string]$Path = '',
        [switch]$UseStart,
        [string]$Command = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $resolved = Resolve-NeoDeskPath $Path
    Add-NeoDeskChocoAction @{
        kind      = 'bin_file'
        name      = $Name
        file_path = $resolved
    }
}

function Add-BinFile {
    param([Parameter(ValueFromRemainingArguments = $true)] $ArgsList)
    Install-BinFile @ArgsList
}

function Generate-BinFile {
    param([Parameter(ValueFromRemainingArguments = $true)] $ArgsList)
    Install-BinFile @ArgsList
}

function Uninstall-BinFile {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
    return
}

function Install-ChocolateyShortcut {
    param(
        [string]$ShortcutFilePath = '',
        [string]$TargetPath = '',
        [string]$WorkingDirectory = '',
        [string]$Arguments = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    Add-NeoDeskChocoAction @{
        kind        = 'shortcut'
        name        = [System.IO.Path]::GetFileNameWithoutExtension($ShortcutFilePath)
        file_path   = (Resolve-NeoDeskPath $TargetPath)
        destination = (Resolve-NeoDeskPath $WorkingDirectory)
        silent_args = $Arguments
    }
}

function Install-ChocolateyPath {
    param(
        [Parameter(Position = 0)]
        [string]$PathToInstall = '',
        [string]$PathType = 'User',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    return
}

function Install-ChocolateyEnvironmentVariable {
    param(
        [string]$VariableName = '',
        [string]$VariableValue = '',
        [string]$VariableType = 'User',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    if ($VariableName) {
        [System.Environment]::SetEnvironmentVariable($VariableName, $VariableValue)
    }
}

function Install-ChocolateyPowershellCommand {
    param(
        [string]$PackageName = '',
        [string]$PsFileFullPath = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    return
}

function Start-ChocolateyProcessAsAdmin {
    param(
        [Parameter(Position = 0)]
        [string]$Statements = '',
        [Parameter(Position = 1)]
        [string]$ExeToRun = '',
        [int[]]$ValidExitCodes = @(0),
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $resolved = Resolve-NeoDeskPath $ExeToRun
    if (-not [string]::IsNullOrWhiteSpace($resolved) -and $resolved -notmatch '^(powershell|cmd|sc|net|reg|regsvr32|schtasks)(\.exe)?$') {
        Add-NeoDeskChocoAction @{
            kind             = 'process'
            file_path        = $resolved
            silent_args      = $Statements
            valid_exit_codes = @($ValidExitCodes)
        }
    }
}

function Update-SessionEnvironment { return }
function refreshenv { return }
function Write-ChocolateySuccess { param([string]$PackageName = '') return }
function Write-ChocolateyFailure { param([string]$PackageName = '', [string]$FailureMessage = '') throw $FailureMessage }
function Get-VirusCheckValid { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return $true }
function Format-FileSize { param([long]$Size = 0) return "$Size B" }
function Get-Service { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return @() }
function Stop-Service { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return }
function Get-CimInstance { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return @() }

Export-ModuleMember -Function *
