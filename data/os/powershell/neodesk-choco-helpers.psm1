# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
#
# NeoDesk OS Native Chocolatey PowerShell Helper Module (/usr/share/neodesk/os/neodesk-choco-helpers.psm1)
#
# Loaded automatically by NeoDesk's native `choco` package engine when executing real upstream
# Chocolatey `tools/chocolateyInstall.ps1` scripts under PowerShell 7 (`/usr/bin/pwsh`).
# Gives the scripts what PowerShell for Windows has and PowerShell for Linux lacks: identities, the registry of the
# app's Wine prefix as HKLM: and HKCU:, the folders of Windows, drive C:, and the short names of commands. Downloads
# payloads with real cryptographic hash verification (SHA-256 / SHA-512 / SHA-1 / MD5), extracts archives, runs
# installers inside isolated Wine prefixes with strict exit-code reporting, and emits a structured JSON execution plan
# (`$env:NEODESK_CHOCO_PLAN_OUT`) for `neodesk-compat`.

$script:NeoDeskChocoActions = [System.Collections.Generic.List[hashtable]]::new()

# ---------------------------------------------------------------------------
# Windows Security Principal compatibility classes for PowerShell on Linux
# ---------------------------------------------------------------------------
# Upstream Chocolatey scripts (e.g. git.install, python3-streams) call
# [System.Security.Principal.WindowsIdentity]::GetCurrent() or construct
# WindowsPrincipal / SecurityIdentifier, which throw PlatformNotSupportedException
# on Linux .NET. Seed PowerShell's TypeCache + TypeAccelerators so both main
# scripts and dot-sourced helper scripts resolve these cleanly.

class NeoDeskNTAccount {
    [string]$Value
    NeoDeskNTAccount([string]$name) { $this.Value = $name }
    NeoDeskNTAccount([string]$domain, [string]$name) {
        $this.Value = if ([string]::IsNullOrEmpty($domain)) { $name } else { "$domain\$name" }
    }
    [string]ToString() { return $this.Value }
    [object]Translate([type]$targetType) {
        if ($targetType -and $targetType.Name -like '*SecurityIdentifier*') {
            if ($this.Value -match 'Administrators?$') { return [NeoDeskSecurityIdentifier]::new('S-1-5-32-544') }
            if ($this.Value -match 'Users?$') { return [NeoDeskSecurityIdentifier]::new('S-1-5-32-545') }
            if ($this.Value -match 'Everyone$') { return [NeoDeskSecurityIdentifier]::new('S-1-1-0') }
            if ($this.Value -match 'SYSTEM$') { return [NeoDeskSecurityIdentifier]::new('S-1-5-18') }
            return [NeoDeskSecurityIdentifier]::new('S-1-5-21-1000-1000-1000-1001')
        }
        return $this
    }
    [bool]Equals([object]$other) {
        if ($null -eq $other) { return $false }
        return $this.Value.Equals($other.ToString(), [System.StringComparison]::OrdinalIgnoreCase)
    }
}

class NeoDeskSecurityIdentifier {
    [string]$Value
    NeoDeskSecurityIdentifier([string]$sddl) {
        $this.Value = if ([string]::IsNullOrWhiteSpace($sddl)) { 'S-1-5-21-1000-1000-1000-1001' } else { $sddl }
    }
    NeoDeskSecurityIdentifier([object]$wellKnown, [object]$domainSid) {
        $name = "$wellKnown"
        $this.Value = switch -Wildcard ($name) {
            'WorldSid'                 { 'S-1-1-0' }
            'LocalSystemSid'           { 'S-1-5-18' }
            'LocalServiceSid'          { 'S-1-5-19' }
            'NetworkServiceSid'        { 'S-1-5-20' }
            'BuiltinAdministratorsSid' { 'S-1-5-32-544' }
            'BuiltinUsersSid'          { 'S-1-5-32-545' }
            'BuiltinGuestsSid'         { 'S-1-5-32-546' }
            'AuthenticatedUserSid'     { 'S-1-5-11' }
            default                    { 'S-1-5-21-1000-1000-1000-1001' }
        }
    }
    [string]ToString() { return $this.Value }
    [object]Translate([type]$targetType) {
        $label = switch ($this.Value) {
            'S-1-1-0'      { 'Everyone' }
            'S-1-5-11'     { 'NT AUTHORITY\Authenticated Users' }
            'S-1-5-18'     { 'NT AUTHORITY\SYSTEM' }
            'S-1-5-19'     { 'NT AUTHORITY\LOCAL SERVICE' }
            'S-1-5-20'     { 'NT AUTHORITY\NETWORK SERVICE' }
            'S-1-5-32-544' { 'BUILTIN\Administrators' }
            'S-1-5-32-545' { 'BUILTIN\Users' }
            'S-1-5-32-546' { 'BUILTIN\Guests' }
            default {
                $u = if ($env:USER) { $env:USER } else { 'user' }
                "NEODESK\$u"
            }
        }
        return [NeoDeskNTAccount]::new($label)
    }
    [bool]Equals([object]$other) {
        if ($null -eq $other) { return $false }
        return $this.Value.Equals($other.ToString(), [System.StringComparison]::OrdinalIgnoreCase)
    }
}

class NeoDeskWindowsIdentity {
    [string]$Name
    [NeoDeskSecurityIdentifier]$User
    [NeoDeskSecurityIdentifier]$Owner
    [bool]$IsSystem = $false
    [bool]$IsAuthenticated = $true
    [bool]$IsAnonymous = $false
    [bool]$IsGuest = $false
    [string]$AuthenticationType = 'Negotiate'
    [System.IntPtr]$Token = [System.IntPtr]::Zero
    [object[]]$Groups

    NeoDeskWindowsIdentity() {
        $u = if ($env:USER) { $env:USER } else { 'user' }
        $this.Name = "NEODESK\$u"
        $this.User = [NeoDeskSecurityIdentifier]::new('S-1-5-21-1000-1000-1000-1001')
        $this.Owner = $this.User
        $this.Groups = @(
            [NeoDeskSecurityIdentifier]::new('S-1-5-32-544'),
            [NeoDeskSecurityIdentifier]::new('S-1-5-32-545'),
            [NeoDeskSecurityIdentifier]::new('S-1-5-11'),
            [NeoDeskSecurityIdentifier]::new('S-1-1-0')
        )
    }
    static [NeoDeskWindowsIdentity]GetCurrent() {
        return [NeoDeskWindowsIdentity]::new()
    }
    static [NeoDeskWindowsIdentity]GetCurrent([bool]$ifImpersonating) {
        if ($ifImpersonating) { return $null }
        return [NeoDeskWindowsIdentity]::new()
    }
    static [NeoDeskWindowsIdentity]GetCurrent([object]$desiredAccess) {
        return [NeoDeskWindowsIdentity]::new()
    }
    [void]Dispose() {}
}

class NeoDeskWindowsPrincipal {
    [object]$Identity
    NeoDeskWindowsPrincipal([object]$identity) {
        $this.Identity = if ($null -ne $identity) { $identity } else { [NeoDeskWindowsIdentity]::GetCurrent() }
    }
    [bool]IsInRole([string]$role) {
        if ([string]::IsNullOrWhiteSpace($role)) { return $false }
        if ($role -match 'Guest') { return $false }
        return ($role -match 'Admin|User|PowerUser|S-1-5-32-544|S-1-5-32-545')
    }
    [bool]IsInRole([int]$rid) {
        return ($rid -eq 544 -or $rid -eq 545 -or $rid -eq 547)
    }
    [bool]IsInRole([object]$role) {
        if ($null -eq $role) { return $false }
        if ($role -is [int]) { return $this.IsInRole([int]$role) }
        $s = "$role"
        if ($s -match 'Guest|546') { return $false }
        if ($s -match 'Administrator|User|PowerUser|544|545|547') { return $true }
        return $false
    }
}

Add-Type -Path (Join-Path $PSScriptRoot 'neodesk-windows.cs') -ErrorAction Stop
Import-Module -Assembly ([NeoDesk.Windows.RegistryProvider].Assembly) -Global

function Initialize-NeoDeskWindowsTypeShims {
    $ta = [PSObject].Assembly.GetType('System.Management.Automation.TypeAccelerators')
    $tc = [PSObject].Assembly.GetType('System.Management.Automation.Language.TypeCache')
    $trsType = [PSObject].Assembly.GetType('System.Management.Automation.Language.TypeResolutionState')
    $posUtil = [PSObject].Assembly.GetType('System.Management.Automation.Language.PositionUtilities')
    $tnType = [System.Management.Automation.Language.TypeName]

    $flags = [System.Reflection.BindingFlags]'Static,NonPublic,Public'
    $trsVal = if ($trsType) {
        $f = $trsType.GetField('UsingSystem', $flags)
        if ($f) { $f.GetValue($null) } else { $null }
    } else { $null }
    $emptyExtent = if ($posUtil) {
        $p = $posUtil.GetProperty('EmptyExtent', $flags)
        if ($p) { $p.GetValue($null) } else { $null }
    } else { $null }
    $addMethod = if ($tc) { $tc.GetMethod('Add', $flags) } else { $null }
    $cacheField = if ($tc) { $tc.GetField('s_cache', $flags) } else { $null }
    $cache = if ($cacheField) { $cacheField.GetValue($null) } else { $null }

    $mappings = @(
        @('System.Security.Principal.WindowsIdentity', [NeoDeskWindowsIdentity]),
        @('Security.Principal.WindowsIdentity', [NeoDeskWindowsIdentity]),
        @('WindowsIdentity', [NeoDeskWindowsIdentity]),
        @('System.Security.Principal.WindowsPrincipal', [NeoDeskWindowsPrincipal]),
        @('Security.Principal.WindowsPrincipal', [NeoDeskWindowsPrincipal]),
        @('WindowsPrincipal', [NeoDeskWindowsPrincipal]),
        @('System.Security.Principal.SecurityIdentifier', [NeoDeskSecurityIdentifier]),
        @('Security.Principal.SecurityIdentifier', [NeoDeskSecurityIdentifier]),
        @('SecurityIdentifier', [NeoDeskSecurityIdentifier]),
        @('System.Security.Principal.NTAccount', [NeoDeskNTAccount]),
        @('Security.Principal.NTAccount', [NeoDeskNTAccount]),
        @('NTAccount', [NeoDeskNTAccount]),
        @('System.Environment', [NeoDesk.Windows.Environment]),
        @('Environment', [NeoDesk.Windows.Environment]),
        @('Microsoft.Win32.Registry', [NeoDesk.Windows.Registry]),
        @('Win32.Registry', [NeoDesk.Windows.Registry])
    )
    foreach ($pair in $mappings) {
        if ($ta) {
            try { $ta::Add($pair[0], $pair[1]) } catch {}
        }
        if ($addMethod -and $trsVal -and $emptyExtent) {
            # `Add` leaves a name alone that PowerShell has already looked up, as it has [System.Environment].
            foreach ($known in @($cache.Keys)) {
                if ($known.Item1.FullName -eq $pair[0]) { $null = $cache.TryRemove($known, [ref]$null) }
            }
            try {
                $tn = [Activator]::CreateInstance(
                    $tnType,
                    [System.Reflection.BindingFlags]'Instance,Public,NonPublic',
                    $null,
                    @($emptyExtent, [string]$pair[0]),
                    $null
                )
                $null = $addMethod.Invoke($null, @($tn, $trsVal, $pair[1]))
            } catch {}
        }
    }
}

# ---------------------------------------------------------------------------
# Drives, the registry, and the short names of commands
# ---------------------------------------------------------------------------

function Initialize-NeoDeskDrives {
    $roots = @{ C = $env:NEODESK_DRIVE_C; Z = '/' }
    foreach ($name in $roots.Keys) {
        if ($roots[$name] -and (Test-Path -LiteralPath $roots[$name]) -and -not (Get-PSDrive -Name $name -ErrorAction Ignore)) {
            $null = New-PSDrive -Name $name -PSProvider FileSystem -Root $roots[$name] -Scope Global
        }
    }
}

# Give the changes that a script made in the registry to Wine: before an installer runs, and at the end.
function Sync-NeoDeskRegistry {
    if (-not $env:NEODESK_WINEPREFIX -or -not [NeoDesk.Windows.WineRegistry]::HasChanges) { return }
    $file = Join-Path ([System.IO.Path]::GetTempPath()) "neodesk-$([guid]::NewGuid()).reg"
    try {
        [System.IO.File]::WriteAllText($file, [NeoDesk.Windows.WineRegistry]::TakeChanges(), [System.Text.Encoding]::Unicode)
        $start = New-NeoDeskWineStart @('regedit', '/S', ('Z:' + $file.Replace('/', '\')))
        $process = [System.Diagnostics.Process]::Start($start)
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) { throw "The changes in the registry could not be saved (regedit ended with $($process.ExitCode))" }
    } finally {
        Remove-Item -LiteralPath $file -ErrorAction Ignore
    }
}

# PowerShell for Linux leaves out the short names that are also programs there, and `mkdir` is a function on Windows.
$windowsAliases = @{
    ac = 'Add-Content'; cat = 'Get-Content'; clear = 'Clear-Host'; compare = 'Compare-Object'; cp = 'Copy-Item'
    cpp = 'Copy-ItemProperty'; curl = 'Invoke-WebRequest'; diff = 'Compare-Object'; gsv = 'Get-Service'
    gwmi = 'Get-WmiObject'; kill = 'Stop-Process'; ls = 'Get-ChildItem'; man = 'help'; mount = 'New-PSDrive'
    mv = 'Move-Item'; ps = 'Get-Process'; rm = 'Remove-Item'; rmdir = 'Remove-Item'; sasv = 'Start-Service'
    sc = 'Set-Content'; sleep = 'Start-Sleep'; sort = 'Sort-Object'; spsv = 'Stop-Service'; start = 'Start-Process'
    tee = 'Tee-Object'; wget = 'Invoke-WebRequest'; write = 'Write-Output'
}
foreach ($alias in $windowsAliases.GetEnumerator()) {
    Set-Alias -Name $alias.Key -Value $alias.Value
}

function mkdir {
    [CmdletBinding(SupportsShouldProcess = $true)]
    param(
        [Parameter(Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [string]$Name,
        [object]$Value,
        [switch]$Force
    )
    process {
        $PSBoundParameters['ErrorAction'] = Get-NeoDeskErrorAction $PSCmdlet
        New-Item -ItemType Directory @PSBoundParameters
    }
}

# What the calling script does on an error: its own setting isn't known in a module.
function Get-NeoDeskErrorAction {
    param([System.Management.Automation.PSCmdlet]$Caller)
    if ($Caller.MyInvocation.BoundParameters.ContainsKey('ErrorAction')) {
        return $Caller.MyInvocation.BoundParameters['ErrorAction']
    }
    return $Caller.SessionState.PSVariable.GetValue('ErrorActionPreference', 'Continue')
}

# The files and folders of a listed folder are just their names as texts on Windows, those that are named themselves,
# found with a wildcard, or chosen with -Include or -Exclude their whole paths. git's package deletes "$toolsPath\$empty"
# and its installer in one go: with whole paths that would be all its files, and the installer wouldn't be found then.
function Get-ChildItem {
    [CmdletBinding(DefaultParameterSetName = 'Items')]
    param(
        [Parameter(ParameterSetName = 'Items', Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralItems', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath', 'LP')]
        [string[]]$LiteralPath,
        [Parameter(Position = 1)]
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [Alias('s', 'r')]
        [switch]$Recurse,
        [uint32]$Depth,
        [switch]$Force,
        [switch]$Name,
        [System.Management.Automation.FlagsExpression[System.IO.FileAttributes]]$Attributes,
        [Alias('ad', 'd')]
        [switch]$Directory,
        [Alias('af')]
        [switch]$File,
        [Alias('ah', 'h')]
        [switch]$Hidden,
        [Alias('ar')]
        [switch]$ReadOnly,
        [Alias('as')]
        [switch]$System
    )
    process {
        $PSBoundParameters['ErrorAction'] = Get-NeoDeskErrorAction $PSCmdlet
        $kind = if ($PSCmdlet.ParameterSetName -eq 'LiteralItems') { 'LiteralPath' } else { 'Path' }
        $places = if ($LiteralPath) { $LiteralPath } elseif ($Path) { $Path } else { '.' }
        foreach ($place in $places) {
            $isListed = -not $Include -and -not $Exclude -and ($kind -eq 'LiteralPath' -or $place -notmatch '[*?[]') -and
                (Test-Path -LiteralPath $place -PathType Container)
            $PSBoundParameters[$kind] = $place
            Microsoft.PowerShell.Management\Get-ChildItem @PSBoundParameters | & {
                process {
                    if ($isListed -and $_ -is [System.IO.FileSystemInfo]) { [NeoDesk.Windows.ListedFile]::ShowName($_) }
                    $_
                }
            }
        }
    }
}

# Windows PowerShell also finds the destination with a wildcard, if it is there: curl's package replaces
# "curl*\bin\curl-ca-bundle.crt" so. PowerShell 7 takes the name as it is.
function Move-Item {
    [CmdletBinding(DefaultParameterSetName = 'Path', SupportsShouldProcess = $true)]
    param(
        [Parameter(ParameterSetName = 'Path', Mandatory = $true, Position = 0, ValueFromPipeline = $true, ValueFromPipelineByPropertyName = $true)]
        [string[]]$Path,
        [Parameter(ParameterSetName = 'LiteralPath', Mandatory = $true, ValueFromPipelineByPropertyName = $true)]
        [Alias('PSPath', 'LP')]
        [string[]]$LiteralPath,
        [Parameter(Position = 1, ValueFromPipelineByPropertyName = $true)]
        [string]$Destination = '.',
        [switch]$Force,
        [string]$Filter,
        [string[]]$Include,
        [string[]]$Exclude,
        [switch]$PassThru
    )
    process {
        $found = @(if ($Destination -match '[*?[]') { Resolve-Path -Path $Destination -ErrorAction Ignore })
        if ($found.Count -eq 1) { $PSBoundParameters['Destination'] = $found[0].ProviderPath }
        $PSBoundParameters['ErrorAction'] = Get-NeoDeskErrorAction $PSCmdlet
        Microsoft.PowerShell.Management\Move-Item @PSBoundParameters
    }
}

Initialize-NeoDeskWindowsTypeShims
Initialize-NeoDeskDrives

# ---------------------------------------------------------------------------
# Plan emission & path translation
# ---------------------------------------------------------------------------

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
    return [NeoDesk.Windows.Environment]::OSVersion.Version
}

function Get-OSName {
    if ((Get-OSVersion).Build -ge 22000) { return 'Windows 11' }
    return 'Windows 10'
}

function Test-ProcessAdminRights {
    return $true
}

function Assert-Elevation {
    return
}

function Set-PowerShellExitCode {
    param([int]$ExitCode = 0)
    $global:LASTEXITCODE = $ExitCode
    $env:ChocolateyExitCode = "$ExitCode"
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

function Get-PackageCacheLocation {
    $base = if ($env:TEMP) { $env:TEMP } else { '/tmp' }
    $pkg = if ($env:chocolateyPackageName) { $env:chocolateyPackageName } else { 'package' }
    $dir = Join-Path $base $pkg
    if (-not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    return $dir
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
    $keys = @(
        'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
        'HKLM:\Software\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
    )
    return Get-ItemProperty -Path $keys -ErrorAction Ignore | Where-Object {
        $_.DisplayName -and ([string]::IsNullOrWhiteSpace($Name) -or $_.DisplayName -like $Name)
    }
}

function Get-AppInstallLocation {
    param(
        [string]$AppNamePattern = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $driveC = if ($env:NEODESK_DRIVE_C) { $env:NEODESK_DRIVE_C }
              elseif ($env:NEODESK_WINEPREFIX) { Join-Path $env:NEODESK_WINEPREFIX 'drive_c' }
              else { $null }
    if (-not $AppNamePattern -or -not $driveC) { return $null }

    # First check Wine's real Uninstall registry keys for an exact InstallLocation.
    $cleanPattern = $AppNamePattern.Replace('\+', '+').Replace('\.', '.')
    $wild = if ($cleanPattern.Contains('*') -or $cleanPattern.Contains('?')) { $cleanPattern } else { "*$cleanPattern*" }
    foreach ($k in (Get-UninstallRegistryKey -SoftwareName $wild)) {
        if ($k.InstallLocation) {
            $loc = Resolve-NeoDeskPath ([string]$k.InstallLocation)
            if ($loc -and (Test-Path -LiteralPath $loc)) { return $loc }
        }
    }

    foreach ($sub in @('Program Files', 'Program Files (x86)', 'tools')) {
        $root = Join-Path $driveC $sub
        if (Test-Path -LiteralPath $root) {
            $hit = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -like $wild } |
                Select-Object -First 1
            if ($hit) { return $hit.FullName }
        }
    }
    return $null
}

# Windows CommandLineToArgvW double-quote / backslash tokenizer (apostrophes stay literal).
function Split-NeoDeskWinArgs {
    param([string]$Raw)
    $tokens = [System.Collections.Generic.List[string]]::new()
    if ([string]::IsNullOrWhiteSpace($Raw)) { return $tokens }
    $cur = [System.Text.StringBuilder]::new()
    $inQuotes = $false
    $hasToken = $false
    $backslashes = 0
    $chars = $Raw.ToCharArray()
    for ($i = 0; $i -lt $chars.Length; $i++) {
        $ch = $chars[$i]
        if ($ch -eq '\') {
            $backslashes++
            continue
        }
        if ($ch -eq '"') {
            if ($backslashes -gt 0) {
                $null = $cur.Append('\', [int][Math]::Floor($backslashes / 2))
                if (($backslashes % 2) -eq 1) {
                    $null = $cur.Append('"')
                    $hasToken = $true
                    $backslashes = 0
                    continue
                }
                $backslashes = 0
            }
            if ($inQuotes -and ($i + 1) -lt $chars.Length -and $chars[$i + 1] -eq '"') {
                $null = $cur.Append('"')
                $hasToken = $true
                $i++
            } else {
                $inQuotes = -not $inQuotes
                $hasToken = $true
            }
            continue
        }
        if ($backslashes -gt 0) {
            $null = $cur.Append('\', $backslashes)
            $backslashes = 0
            $hasToken = $true
        }
        if (-not $inQuotes -and [char]::IsWhiteSpace($ch)) {
            if ($hasToken) {
                $tokens.Add($cur.ToString())
                $null = $cur.Clear()
                $hasToken = $false
            }
        } else {
            $null = $cur.Append($ch)
            $hasToken = $true
        }
    }
    if ($backslashes -gt 0) {
        $null = $cur.Append('\', $backslashes)
        $hasToken = $true
    }
    if ($hasToken) { $tokens.Add($cur.ToString()) }
    return $tokens
}

function Normalize-NeoDeskArgs {
    param([object]$RawArgs)
    if ($null -eq $RawArgs) { return '' }
    if ($RawArgs -is [System.Array]) {
        $parts = foreach ($item in $RawArgs) {
            $s = [string]$item
            if ([string]::IsNullOrWhiteSpace($s)) { continue }
            if ($s -match '\s' -and -not ($s.StartsWith('"') -and $s.EndsWith('"'))) { "`"$s`"" } else { $s }
        }
        return ($parts -join ' ')
    }
    return [string]$RawArgs
}

function Test-NeoDeskValidExitCode {
    param(
        [int]$ExitCode,
        [int[]]$ValidExitCodes = @(0, 3010, 1641)
    )
    $accepted = if ($null -eq $ValidExitCodes -or $ValidExitCodes.Count -eq 0) { @(0, 3010, 1641) } else { $ValidExitCodes }
    foreach ($v in $accepted) {
        if ($ExitCode -eq $v) { return $true }
        # Wine returns 32-bit Win32 exit codes truncated to 8-bit POSIX exit status (e.g. 3010 -> 194, 1641 -> 105).
        # Never match 0 against non-zero multiples of 256.
        if ($v -gt 0 -and $ExitCode -gt 0 -and (($v -band 0xFF) -eq $ExitCode)) { return $true }
    }
    return $false
}

function Get-NeoDeskMsiErrorSummary {
    param([string]$LogPath)
    if (-not $LogPath -or -not (Test-Path -LiteralPath $LogPath)) { return '' }
    try {
        $bytes = [System.IO.File]::ReadAllBytes($LogPath)
        $text = if ($bytes.Length -ge 2 -and $bytes[0] -eq 0xFF -and $bytes[1] -eq 0xFE) {
            [System.Text.Encoding]::Unicode.GetString($bytes)
        } else {
            [System.Text.Encoding]::UTF8.GetString($bytes)
        }
        $hits = $text -split "`r?`n" | Where-Object {
            $_ -match 'Error 0x|Return value 3|Installation failed|MainEngineThread is returning|failed to '
        } | Select-Object -Last 3
        if ($hits) { return (' — ' + (($hits | ForEach-Object { $_.Trim() }) -join ' | ')) }
    } catch {}
    return ''
}

# A start of Wine in the app's prefix.
function New-NeoDeskWineStart {
    param([string[]]$Arguments)
    $wineBin = if ($env:WINELOADER -and (Test-Path -LiteralPath $env:WINELOADER)) { $env:WINELOADER } else { '/usr/bin/wine' }
    $start = [System.Diagnostics.ProcessStartInfo]::new($wineBin)
    $start.UseShellExecute = $false
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    $null = $start.Environment.Remove('DISPLAY')
    $null = $start.Environment.Remove('WAYLAND_SOCKET')
    if ([string]::IsNullOrWhiteSpace($env:WAYLAND_DISPLAY)) { $null = $start.Environment.Remove('WAYLAND_DISPLAY') }
    $start.Environment['WINEPREFIX'] = $env:NEODESK_WINEPREFIX
    $start.Environment['WINEDEBUG'] = '-all'
    $start.Environment['WINEDLLOVERRIDES'] = 'mscoree,mshtml,winemenubuilder.exe='
    $start.Environment['NEODESK_FAST_DIRCACHE'] = '1'
    $start.Environment['NEODESK_FAST_REGCACHE'] = '1'
    $start.Environment['NEODESK_VIRTUAL_THP'] = '1'
    return $start
}

function Invoke-NeoDeskWineInstaller {
    param(
        [string]$InstallerPath,
        [string]$FileType = 'exe',
        [object]$SilentArgs = '',
        [int[]]$ValidExitCodes = @(0, 3010, 1641)
    )
    if (-not $env:NEODESK_WINEPREFIX) { return $false }
    if (-not (Test-Path -LiteralPath $InstallerPath)) { throw "The installer '$InstallerPath' does not exist" }
    Sync-NeoDeskRegistry
    $ext = $FileType.TrimStart('.').ToLowerInvariant()
    $isMsi = ($ext -eq 'msi') -or $InstallerPath.ToLowerInvariant().EndsWith('.msi')
    $silentText = Normalize-NeoDeskArgs $SilentArgs
    $parsedArgs = Split-NeoDeskWinArgs $silentText

    $wineserverBin = if ($env:WINESERVER -and (Test-Path -LiteralPath $env:WINESERVER)) { $env:WINESERVER } else { '/usr/bin/wineserver' }
    $psi = New-NeoDeskWineStart
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.WorkingDirectory = (Split-Path -Parent $InstallerPath)

    $msiLogPath = $null
    if ($isMsi) {
        $winPath = 'Z:' + $InstallerPath.Replace('/', '\')
        $psi.ArgumentList.Add('msiexec')
        $psi.ArgumentList.Add('/i')
        $psi.ArgumentList.Add($winPath)
        $hasQuiet = $false
        $hasNoRestart = $false
        $hasLog = $false
        foreach ($tok in $parsedArgs) {
            if ($tok -ieq '/i' -or $tok.ToLowerInvariant().EndsWith('.msi')) { continue }
            $low = $tok.ToLowerInvariant()
            if ($low.StartsWith('/q')) { $hasQuiet = $true }
            if ($low -eq '/norestart') { $hasNoRestart = $true }
            if ($low -match '^/l') { $hasLog = $true }
            $psi.ArgumentList.Add($tok)
        }
        if (-not $hasQuiet) { $psi.ArgumentList.Add('/qn') }
        if (-not $hasNoRestart) { $psi.ArgumentList.Add('/norestart') }
        if (-not $hasLog) {
            $tmpDir = if ($env:TEMP) { $env:TEMP } else { '/tmp' }
            $msiLogPath = Join-Path $tmpDir ("msi-" + [System.IO.Path]::GetFileNameWithoutExtension($InstallerPath) + ".log")
            $psi.ArgumentList.Add('/l*e')
            $psi.ArgumentList.Add('Z:' + $msiLogPath.Replace('/', '\'))
        }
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
    if (-not $proc) {
        throw "Failed to launch installer '$InstallerPath'"
    }
    $proc.BeginOutputReadLine()
    $proc.BeginErrorReadLine()
    # neodesk-compat watches whether it still works, and ends it if it doesn't. Without a time, this would also wait for
    # the programs that the installer has started (Ditto's starts Ditto), because they share its output.
    while (-not $proc.WaitForExit(500)) { continue }
    $exitCode = $proc.ExitCode
    $proc.Dispose()

    # Wait briefly for two-stage child installers (Inno/NSIS/MSI) to flush Program Files before
    # returning so subsequent Get-AppInstallLocation / Install-BinFile calls see the installed files.
    if (Test-Path -LiteralPath $wineserverBin) {
        $wsi = [System.Diagnostics.ProcessStartInfo]::new()
        $wsi.FileName = $wineserverBin
        $wsi.ArgumentList.Add('-w')
        $wsi.UseShellExecute = $false
        $wsi.Environment['WINEPREFIX'] = $env:NEODESK_WINEPREFIX
        $wp = [System.Diagnostics.Process]::Start($wsi)
        if ($wp) {
            if (-not $wp.WaitForExit(12000)) { [NeoDesk.Windows.WineRegistry]::ProgramsStillRun($wp) }
        }
    }

    if (-not (Test-NeoDeskValidExitCode -ExitCode $exitCode -ValidExitCodes $ValidExitCodes)) {
        $detail = if ($msiLogPath) { Get-NeoDeskMsiErrorSummary $msiLogPath } else { '' }
        if ($msiLogPath -and (Test-Path -LiteralPath $msiLogPath)) { Remove-Item -Force -LiteralPath $msiLogPath -ErrorAction SilentlyContinue }
        $kind = if ($isMsi) { 'msiexec' } else { 'installer' }
        $acceptedText = if ($ValidExitCodes -and $ValidExitCodes.Count -gt 0) { $ValidExitCodes -join ', ' } else { '0, 3010, 1641' }
        throw "$kind failed for '$InstallerPath' with exit code $exitCode (valid exit codes: $acceptedText)$detail"
    }
    if ($msiLogPath -and (Test-Path -LiteralPath $msiLogPath)) {
        Remove-Item -Force -LiteralPath $msiLogPath -ErrorAction SilentlyContinue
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

function Get-WebHeaders {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Url,
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $headers = @{}
    $raw = & /usr/bin/curl -fsSLI --connect-timeout 15 --max-time 30 -A 'Chocolatey Command Line' $Url 2>$null
    foreach ($line in $raw) {
        if ($line -match '^([^:]+):\s*(.*)$') {
            $headers[$Matches[1].Trim()] = $Matches[2].Trim()
        }
    }
    return $headers
}

function Get-WebContent {
    param(
        [Parameter(Mandatory = $true, Position = 0)]
        [string]$Url,
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $out = & /usr/bin/curl -fsSL --connect-timeout 15 --max-time 60 -A 'Chocolatey Command Line' $Url
    return ($out -join "`n")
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
        '--connect-timeout', '20', '--speed-limit', '1000', '--speed-time', '60',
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

function Uninstall-ChocolateyPackage {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
    return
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

function Register-Application {
    param(
        [Parameter(Position = 0)]
        [string]$Path = '',
        [Parameter(Position = 1)]
        [string]$Name = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $resolved = Resolve-NeoDeskPath $Path
    if (-not [string]::IsNullOrWhiteSpace($resolved) -and (Test-Path -LiteralPath $resolved)) {
        $binName = if (-not [string]::IsNullOrWhiteSpace($Name)) { $Name } else { [System.IO.Path]::GetFileNameWithoutExtension($resolved) }
        Add-NeoDeskChocoAction @{
            kind      = 'bin_file'
            name      = $binName
            file_path = $resolved
        }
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

function Install-ChocolateyDesktopLink {
    param(
        [Parameter(Position = 0)]
        [string]$TargetFilePath = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    $name = [System.IO.Path]::GetFileNameWithoutExtension($TargetFilePath)
    Install-ChocolateyShortcut -ShortcutFilePath "$name.lnk" -TargetPath $TargetFilePath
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

function Uninstall-ChocolateyPath {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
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
        [NeoDesk.Windows.Environment]::SetEnvironmentVariable($VariableName, $VariableValue, $VariableType)
    }
}

function Install-ChocolateyPowershellCommand {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
    return
}

function Install-ChocolateyFileAssociation {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
    return
}

function Install-ChocolateyPinnedTaskBarItem {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
    return
}

function Install-ChocolateyExplorerMenuItem {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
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

function Get-NeoDeskWmiResult {
    param([string]$ClassName = '')
    switch -Wildcard ($ClassName.ToLowerInvariant()) {
        'win32_operatingsystem' {
            $version = Get-OSVersion
            return [pscustomobject]@{
                Caption            = "Microsoft $(Get-OSName) Pro"
                Version            = $version.ToString(3)
                BuildNumber        = "$($version.Build)"
                OSArchitecture     = '64-bit'
                OperatingSystemSKU = 48
                ProductType        = 1
                SystemDirectory    = 'C:\windows\system32'
            }
        }
        'win32_processor' {
            return [pscustomobject]@{
                AddressWidth = 64
                DataWidth    = 64
                Architecture = 9
            }
        }
        'win32_computersystem' {
            return [pscustomobject]@{
                SystemType = 'x64-based PC'
                Domain     = 'WORKGROUP'
                PartOfDomain = $false
            }
        }
        default {
            return @()
        }
    }
}

function Get-WmiObject {
    param(
        [Alias('ClassName')]
        [Parameter(Position = 0)]
        [string]$Class = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    return (Get-NeoDeskWmiResult -ClassName $Class)
}

function Get-CimInstance {
    param(
        [Alias('Class')]
        [Parameter(Position = 0)]
        [string]$ClassName = '',
        [Parameter(ValueFromRemainingArguments = $true)]
        $ExtraArgs
    )
    return (Get-NeoDeskWmiResult -ClassName $ClassName)
}

# Packages give everybody the right to run a program, or keep others from changing it. An app's drive belongs to one
# person here, and nobody else gets in, so there are no rights to read or change.
function Get-Acl {
    param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs)
    $acl = [pscustomobject]@{
        Owner  = [NeoDeskWindowsIdentity]::GetCurrent().Name
        Access = @()
    }
    $acl | Add-Member -MemberType ScriptMethod -Name SetAccessRuleProtection -Value { param($a, $b) }
    $acl | Add-Member -MemberType ScriptMethod -Name SetAccessRule -Value { param($rule) }
    $acl | Add-Member -MemberType ScriptMethod -Name AddAccessRule -Value { param($rule) }
    $acl | Add-Member -MemberType ScriptMethod -Name RemoveAccessRule -Value { param($rule) }
    $acl | Add-Member -MemberType ScriptMethod -Name SetOwner -Value { param($owner) }
    return $acl
}

function Set-Acl { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return }

function Update-SessionEnvironment { return }
function refreshenv { return }
function Write-ChocolateySuccess { param([string]$PackageName = '') return }
function Write-ChocolateyFailure { param([string]$PackageName = '', [string]$FailureMessage = '') throw $FailureMessage }
function Get-VirusCheckValid { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return $true }
function Format-FileSize { param([long]$Size = 0) return "$Size B" }
function Get-Service { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return @() }
function Start-Service { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return }
function Stop-Service { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return }
function Restart-Service { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return }
function Set-Service { param([Parameter(ValueFromRemainingArguments = $true)] $ExtraArgs) return }

Export-ModuleMember -Function * -Alias *
