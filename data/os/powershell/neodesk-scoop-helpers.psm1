# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
#
# NeoDesk OS Native Scoop PowerShell Helper Module (/usr/share/neodesk/os/neodesk-scoop-helpers.psm1)
#
# Loaded automatically by NeoDesk's native `scoop` package manager when executing upstream Scoop
# `pre_install`, `installer.script`, and `post_install` PowerShell hooks under PowerShell 7
# (`/usr/bin/pwsh`). Normalizes Windows backslash path separators (`"$dir\foo"`, `"$persist_dir\bar"`)
# cleanly for Linux and provides Scoop's core helper functions (`ensure`, `info`, `warn`, `error`,
# `abort`, `Expand-7zipArchive`, `Expand-ZipArchive`, `Expand-MsiArchive`, `Expand-InnoArchive`,
# `Expand-DarkArchive`, `Get-EnvVar`, `Set-EnvVar`).

function ConvertTo-NeoDeskScoopPath {
    param([object]$Value)
    if ($null -eq $Value) { return $null }
    if ($Value -is [string]) {
        $p = $Value.Replace('\', '/')
        if ($p -match '^[Cc]:/(.*)$' -and $env:NEODESK_DRIVE_C) {
            return (Join-Path $env:NEODESK_DRIVE_C $Matches[1])
        }
        return $p
    }
    if ($Value -is [System.Array]) {
        return @($Value | ForEach-Object { ConvertTo-NeoDeskScoopPath $_ })
    }
    return $Value
}

function ConvertTo-NeoDeskBoundPathParams {
    param(
        [hashtable]$Bound,
        [string[]]$Keys = @('Path', 'LiteralPath', 'Destination', 'FilePath')
    )
    $copy = @{}
    foreach ($k in $Bound.Keys) {
        if ($Keys -contains $k) {
            $copy[$k] = ConvertTo-NeoDeskScoopPath $Bound[$k]
        } else {
            $copy[$k] = $Bound[$k]
        }
    }
    return $copy
}

function Test-Path {
    [CmdletBinding(DefaultParameterSetName = 'Path')]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [string[]]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [Microsoft.PowerShell.Commands.TestPathType]$PathType,
        [switch]$IsValid,
        [datetime]$OlderThan,
        [datetime]$NewerThan
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Test-Path @p
    }
}

function New-Item {
    [CmdletBinding(SupportsShouldProcess = $true)]
    param(
        [Parameter(Position = 0, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ValueFromPipelineByPropertyName = $true)]
        [string]$Name,
        [Alias('Type')]
        [string]$ItemType,
        [Parameter(ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [object]$Value,
        [switch]$Force,
        [object]$Target
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters -Keys @('Path', 'Name', 'Target')
        if ($p.ContainsKey('Path') -and $p['Path']) {
            foreach ($entry in @($p['Path'])) {
                $targetDir = if ($p.ContainsKey('Name') -and $p['Name']) {
                    $entry
                } else {
                    Microsoft.PowerShell.Management\Split-Path -Parent $entry
                }
                if ($targetDir -and -not (Microsoft.PowerShell.Management\Test-Path -LiteralPath $targetDir)) {
                    Microsoft.PowerShell.Management\New-Item -ItemType Directory -Path $targetDir -Force | Out-Null
                }
            }
        }
        Microsoft.PowerShell.Management\New-Item @p
    }
}

function Copy-Item {
    [CmdletBinding(DefaultParameterSetName = 'Path', SupportsShouldProcess = $true)]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [Parameter(Position = 1, ValueFromPipelineByPropertyName = $true)]
        [string]$Destination,
        [switch]$Container,
        [switch]$Force,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$Recurse,
        [switch]$PassThru
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        if ($p.ContainsKey('Destination') -and $p['Destination']) {
            $dst = [string]$p['Destination']
            if ($dst.EndsWith('/') -and -not (Microsoft.PowerShell.Management\Test-Path -LiteralPath $dst)) {
                Microsoft.PowerShell.Management\New-Item -ItemType Directory -Path $dst -Force | Out-Null
            } else {
                $parent = Microsoft.PowerShell.Management\Split-Path -Parent $dst
                if ($parent -and -not (Microsoft.PowerShell.Management\Test-Path -LiteralPath $parent)) {
                    Microsoft.PowerShell.Management\New-Item -ItemType Directory -Path $parent -Force | Out-Null
                }
            }
        }
        Microsoft.PowerShell.Management\Copy-Item @p
    }
}

function Move-Item {
    [CmdletBinding(DefaultParameterSetName = 'Path', SupportsShouldProcess = $true)]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [Parameter(Position = 1, ValueFromPipelineByPropertyName = $true)]
        [string]$Destination,
        [switch]$Force,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$PassThru
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Move-Item @p
    }
}

function Remove-Item {
    [CmdletBinding(DefaultParameterSetName = 'Path', SupportsShouldProcess = $true)]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$Recurse,
        [switch]$Force
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Remove-Item @p
    }
}

function Get-Item {
    [CmdletBinding(DefaultParameterSetName = 'Path')]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$Force
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Get-Item @p
    }
}

function Get-ChildItem {
    [CmdletBinding(DefaultParameterSetName = 'Items')]
    param(
        [Parameter(ParameterSetName = 'Items', Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralItems', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [Parameter(Position = 1)]
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$Recurse,
        [uint32]$Depth,
        [switch]$Force,
        [switch]$Name,
        [switch]$Directory,
        [switch]$File
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Get-ChildItem @p
    }
}

function Get-Content {
    [CmdletBinding(DefaultParameterSetName = 'Path')]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [int64]$ReadCount,
        [int64]$TotalCount,
        [int]$Tail,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$Force,
        [switch]$Raw,
        [object]$Encoding,
        [switch]$AsByteStream
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Get-Content @p
    }
}

function Set-Content {
    [CmdletBinding(DefaultParameterSetName = 'Path', SupportsShouldProcess = $true)]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [Parameter(Mandatory = $true, Position = 1, ValueFromPipeline = $true)]
        [AllowEmptyCollection()]
        [AllowEmptyString()]
        [AllowNull()]
        [object[]]$Value,
        [switch]$PassThru,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$Force,
        [object]$Encoding,
        [switch]$NoNewline,
        [switch]$AsByteStream
    )
    begin { $buf = [System.Collections.Generic.List[object]]::new() }
    process {
        foreach ($v in $Value) { $buf.Add($v) }
    }
    end {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        $p['Value'] = @($buf)
        Microsoft.PowerShell.Management\Set-Content @p
    }
}

function Add-Content {
    [CmdletBinding(DefaultParameterSetName = 'Path', SupportsShouldProcess = $true)]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [Parameter(Mandatory = $true, Position = 1, ValueFromPipeline = $true)]
        [AllowEmptyCollection()]
        [AllowEmptyString()]
        [AllowNull()]
        [object[]]$Value,
        [switch]$PassThru,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$Force,
        [object]$Encoding,
        [switch]$NoNewline
    )
    begin { $buf = [System.Collections.Generic.List[object]]::new() }
    process {
        foreach ($v in $Value) { $buf.Add($v) }
    }
    end {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        $p['Value'] = @($buf)
        Microsoft.PowerShell.Management\Add-Content @p
    }
}

function Out-File {
    [CmdletBinding(DefaultParameterSetName = 'ByPath')]
    param(
        [Parameter(ParameterSetName = 'ByPath', Mandatory = $true, Position = 0)]
        [string]$FilePath,
        [Parameter(ParameterSetName = 'ByLiteralPath', Mandatory = $true)]
        [Alias('PSPath')]
        [string]$LiteralPath,
        [object]$Encoding,
        [switch]$Append,
        [switch]$Force,
        [switch]$NoClobber,
        [int]$Width,
        [switch]$NoNewline,
        [Parameter(ValueFromPipeline = $true)]
        [psobject]$InputObject
    )
    begin { $buf = [System.Collections.Generic.List[psobject]]::new() }
    process {
        if ($PSBoundParameters.ContainsKey('InputObject')) { $buf.Add($InputObject) }
    }
    end {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        $null = $p.Remove('InputObject')
        @($buf) | Microsoft.PowerShell.Utility\Out-File @p
    }
}

function Resolve-Path {
    [CmdletBinding(DefaultParameterSetName = 'Path')]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true)]
        [Alias('PSPath')]
        [string[]]$LiteralPath,
        [switch]$Relative
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Resolve-Path @p
    }
}

function Join-Path {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string[]]$Path,
        [Parameter(Position = 1)]
        [string]$ChildPath = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        [string[]]$AdditionalChildPath,
        [switch]$Resolve
    )
    $normPath = ConvertTo-NeoDeskScoopPath $Path
    $normChild = ConvertTo-NeoDeskScoopPath $ChildPath
    $argsMap = @{ Path = $normPath; ChildPath = $normChild }
    if ($AdditionalChildPath) {
        $argsMap['AdditionalChildPath'] = @(ConvertTo-NeoDeskScoopPath $AdditionalChildPath)
    }
    if ($Resolve) { $argsMap['Resolve'] = $true }
    Microsoft.PowerShell.Management\Join-Path @argsMap
}

function Set-Location {
    [CmdletBinding(DefaultParameterSetName = 'Path')]
    param(
        [Parameter(ParameterSetName = 'Path', Position = 0, ValueFromPipeline = $true)]
        [string]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true)]
        [string]$LiteralPath,
        [switch]$PassThru
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Set-Location @p
    }
}

function Push-Location {
    [CmdletBinding(DefaultParameterSetName = 'Path')]
    param(
        [Parameter(ParameterSetName = 'Path', Position = 0, ValueFromPipeline = $true)]
        [string]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true)]
        [string]$LiteralPath,
        [switch]$PassThru
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Push-Location @p
    }
}

function Rename-Item {
    [CmdletBinding(DefaultParameterSetName = 'Path', SupportsShouldProcess = $true)]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath')]
        [string]$LiteralPath,
        [Parameter(Mandatory = $true, Position = 1)]
        [string]$NewName,
        [switch]$Force,
        [switch]$PassThru
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters -Keys @('Path', 'LiteralPath', 'NewName')
        Microsoft.PowerShell.Management\Rename-Item @p
    }
}

function Split-Path {
    [CmdletBinding(DefaultParameterSetName = 'ParentSet')]
    param(
        [Parameter(Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'ParentSet')]
        [switch]$Parent,
        [Parameter(ParameterSetName = 'LeafSet')]
        [switch]$Leaf,
        [Parameter(ParameterSetName = 'LeafBaseSet')]
        [switch]$LeafBase,
        [Parameter(ParameterSetName = 'ExtensionSet')]
        [switch]$Extension,
        [Parameter(ParameterSetName = 'QualifierSet')]
        [switch]$Qualifier,
        [Parameter(ParameterSetName = 'NoQualifierSet')]
        [switch]$NoQualifier,
        [Parameter(ParameterSetName = 'IsAbsoluteSet')]
        [switch]$IsAbsolute,
        [switch]$Resolve
    )
    process {
        $p = ConvertTo-NeoDeskBoundPathParams $PSBoundParameters
        Microsoft.PowerShell.Management\Split-Path @p
    }
}

function Expand-Archive {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Path,
        [Parameter(Position = 1)]
        [string]$DestinationPath = '.',
        [switch]$Force
    )
    $src = ConvertTo-NeoDeskScoopPath $Path
    $dst = ConvertTo-NeoDeskScoopPath $DestinationPath
    Microsoft.PowerShell.Archive\Expand-Archive -LiteralPath $src -DestinationPath $dst -Force:$Force
}

# --- Core Scoop helper functions (matching Scoop lib/core.ps1 & lib/decompress.ps1) ---

function ensure {
    param([string]$dir)
    $d = ConvertTo-NeoDeskScoopPath $dir
    if ($d -and -not (Microsoft.PowerShell.Management\Test-Path -LiteralPath $d)) {
        Microsoft.PowerShell.Management\New-Item -ItemType Directory -Path $d -Force | Out-Null
    }
    return $d
}

function info { param([string]$msg) Write-Host $msg }
function warn { param([string]$msg) Write-Warning $msg }
function error { param([string]$msg) Write-Error $msg }
function success { param([string]$msg) Write-Host $msg }
function abort { param([string]$msg, [int]$exit_code = 1) throw $msg }

function movedir {
    param([string]$from, [string]$to)
    $src = ConvertTo-NeoDeskScoopPath $from
    $dst = ensure $to
    if (Microsoft.PowerShell.Management\Test-Path -LiteralPath $src) {
        Microsoft.PowerShell.Management\Get-ChildItem -LiteralPath $src -Force | ForEach-Object {
            Microsoft.PowerShell.Management\Move-Item -LiteralPath $_.FullName -Destination $dst -Force
        }
        Microsoft.PowerShell.Management\Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Expand-7zipArchive {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Path,
        [Parameter(Position = 1)]
        [string]$DestinationPath = '.',
        [string]$ExtractDir = '',
        [switch]$Overwrite,
        [switch]$Removal,
        [string[]]$Switches = @()
    )
    $src = ConvertTo-NeoDeskScoopPath $Path
    $dst = ensure $DestinationPath
    $sevenZip = if (Microsoft.PowerShell.Management\Test-Path -LiteralPath '/usr/bin/7z') { '/usr/bin/7z' } else { '/usr/bin/7zz' }
    if (-not (Microsoft.PowerShell.Management\Test-Path -LiteralPath $sevenZip)) {
        throw "Expand-7zipArchive: 7z not found"
    }
    $argsList = @('x', $src, "-o$dst", '-y')
    if ($Switches) { $argsList += $Switches }
    & $sevenZip @argsList | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Expand-7zipArchive failed (exit $LASTEXITCODE) for $src" }
    if ($ExtractDir) {
        $sub = Join-Path $dst $ExtractDir
        if (Microsoft.PowerShell.Management\Test-Path -LiteralPath $sub) { movedir $sub $dst }
    }
    if ($Removal) { Microsoft.PowerShell.Management\Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue }
}

function Expand-ZipArchive {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Path,
        [Parameter(Position = 1)]
        [string]$DestinationPath = '.',
        [string]$ExtractDir = '',
        [switch]$Removal
    )
    Expand-7zipArchive -Path $Path -DestinationPath $DestinationPath -ExtractDir $ExtractDir -Removal:$Removal
}

function Expand-InnoArchive {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Path,
        [Parameter(Position = 1)]
        [string]$DestinationPath = '.',
        [string]$ExtractDir = '',
        [switch]$Removal
    )
    $src = ConvertTo-NeoDeskScoopPath $Path
    $dst = ensure $DestinationPath
    if (-not (Microsoft.PowerShell.Management\Test-Path -LiteralPath '/usr/bin/innoextract')) {
        throw "Expand-InnoArchive: innoextract not found"
    }
    & /usr/bin/innoextract --silent --extract --output-dir $dst $src | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Expand-InnoArchive failed (exit $LASTEXITCODE) for $src" }
    if ($ExtractDir) {
        $sub = Join-Path $dst $ExtractDir
        if (Microsoft.PowerShell.Management\Test-Path -LiteralPath $sub) { movedir $sub $dst }
    }
    if ($Removal) { Microsoft.PowerShell.Management\Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue }
}

function Expand-MsiArchive {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Path,
        [Parameter(Position = 1)]
        [string]$DestinationPath = '.',
        [string]$ExtractDir = '',
        [switch]$Removal
    )
    $src = ConvertTo-NeoDeskScoopPath $Path
    $dst = ensure $DestinationPath
    if (Microsoft.PowerShell.Management\Test-Path -LiteralPath '/usr/bin/msiextract') {
        & /usr/bin/msiextract -C $dst $src | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Expand-MsiArchive (msiextract) failed (exit $LASTEXITCODE) for $src" }
    } elseif ((Microsoft.PowerShell.Management\Test-Path -LiteralPath '/usr/bin/wine') -and $env:NEODESK_WINEPREFIX) {
        $winSrc = 'Z:' + $src.Replace('/', '\')
        $winDst = 'Z:' + $dst.Replace('/', '\')
        $env:WINEPREFIX = $env:NEODESK_WINEPREFIX
        $env:WINEDEBUG = '-all'
        & /usr/bin/wine msiexec /a $winSrc /qn "TARGETDIR=$winDst" | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Expand-MsiArchive (msiexec) failed (exit $LASTEXITCODE) for $src" }
    } else {
        throw "Expand-MsiArchive: neither msiextract nor wine is available"
    }
    if ($ExtractDir) {
        $sub = Join-Path $dst $ExtractDir
        if (Microsoft.PowerShell.Management\Test-Path -LiteralPath $sub) { movedir $sub $dst }
    }
    if ($Removal) { Microsoft.PowerShell.Management\Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue }
}

function Expand-DarkArchive {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Path,
        [Parameter(Position = 1)]
        [string]$DestinationPath = '.',
        [switch]$Removal
    )
    throw "Expand-DarkArchive (WiX Burn bundle unpacker) is not supported natively on Linux yet; install a native package (`pacman`/`brew`) or run the Windows installer directly."
}

function Get-EnvVar {
    param([string]$Name, [switch]$Global)
    return [Environment]::GetEnvironmentVariable($Name)
}

function Set-EnvVar {
    param([string]$Name, [string]$Value, [switch]$Global)
    [Environment]::SetEnvironmentVariable($Name, $Value)
}

Export-ModuleMember -Function @(
    'ConvertTo-NeoDeskScoopPath',
    'Test-Path', 'New-Item', 'Copy-Item', 'Move-Item', 'Remove-Item',
    'Get-Item', 'Get-ChildItem', 'Get-Content', 'Set-Content', 'Add-Content',
    'Out-File', 'Resolve-Path', 'Join-Path', 'Split-Path', 'Rename-Item',
    'Set-Location', 'Push-Location',
    'Expand-Archive',
    'ensure', 'info', 'warn', 'error', 'success', 'abort', 'movedir',
    'Expand-7zipArchive', 'Expand-ZipArchive', 'Expand-InnoArchive',
    'Expand-MsiArchive', 'Expand-DarkArchive',
    'Get-EnvVar', 'Set-EnvVar'
)
