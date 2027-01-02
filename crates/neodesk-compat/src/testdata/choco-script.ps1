# What install scripts of Chocolatey packages do, as it is on Windows PowerShell 5.1. Each line that differs is told.
# Run by the tests of pkgmgr.rs in a prefix whose registry they write.

$failed = 0
function Check([string]$What, $Expected, [scriptblock]$Script) {
    $got = try { @(& $Script) -join ' | ' } catch { "error: $($_.Exception.Message)" }
    if ($got -cne "$Expected") {
        "$What`: expected '$Expected', got '$got'"
        $script:failed++
    }
}

$uninstall = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
$drive = $env:NEODESK_DRIVE_C

# The registry of the prefix
Check 'a value' '1.0.0' { (Get-ItemProperty "$uninstall\TestApp").DisplayVersion }
Check 'values of all keys' 'Café | TestApp 1.0' { (Get-ItemProperty "$uninstall\*").DisplayName }
Check 'several paths' 'TestApp 1.0 | Old 32' {
    (Get-ItemProperty "$uninstall\Test*", 'HKLM:\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*').DisplayName
}
Check 'a key that is there' 'True' { Test-Path "$uninstall\TestApp" }
Check 'a key that is not there' 'False' { Test-Path "$uninstall\Nothing" }
Check 'keys as texts' "HKEY_LOCAL_MACHINE\Software\Microsoft\Windows\CurrentVersion\Uninstall\TestApp" {
    (Get-ChildItem $uninstall) -match 'TestApp'
}
Check 'keys' 'Cafe | TestApp' { (Get-ChildItem $uninstall).PSChildName }
Check 'a value of a key' 'TestApp 1.0' { (Get-Item "$uninstall\TestApp").GetValue('DisplayName') }
Check 'a default value' 'txtfile' { (Get-ItemProperty 'HKLM:\Software\Classes\.txt').'(default)' }
Check 'classes' 'txtfile' { (Get-ItemProperty 'Registry::HKEY_CLASSES_ROOT\.txt').'(default)' }
Check 'through .NET' 'TestApp 1.0' {
    [Microsoft.Win32.Registry]::GetValue('HKEY_LOCAL_MACHINE\Software\Microsoft\Windows\CurrentVersion\Uninstall\TestApp', 'DisplayName', '')
}
Check 'a value to expand' "$drive/Program Files\TestApp\x.exe" { (Get-ItemProperty "$uninstall\TestApp").ModifyPath }
Check 'an app' 'TestApp 1.0' { (Get-UninstallRegistryKey -SoftwareName 'TestApp*').DisplayName }
Check 'an app of 32 bits' 'Old 32' { (Get-UninstallRegistryKey -SoftwareName 'Old*').DisplayName }
Check 'the folder of an app' 'True' { Test-Path -LiteralPath (Get-AppInstallLocation 'TestApp') }

Check 'a new number' '1' {
    New-Item 'HKCU:\Software\NeoDesk Test' -Force | Out-Null
    New-ItemProperty -Path 'HKCU:\Software\NeoDesk Test' -Name Count -Value 1 -PropertyType DWord | Out-Null
    (Get-ItemProperty 'HKCU:\Software\NeoDesk Test').Count
}
Check 'a changed text' "a`"b\c" {
    Set-ItemProperty 'HKCU:\Software\NeoDesk Test' -Name Text -Value "a`"b\c"
    (Get-ItemProperty 'HKCU:\Software\NeoDesk Test').Text
}
Check 'a removed value' '' {
    Remove-ItemProperty "$uninstall\TestApp" -Name DisplayVersion
    (Get-ItemProperty "$uninstall\TestApp").DisplayVersion
}
Check 'a removed key' 'False' { Remove-Item "$uninstall\Cafe" -Recurse; Test-Path "$uninstall\Cafe" }
Check 'what is saved' 'True | True | True | True' {
    $changes = [NeoDesk.Windows.WineRegistry]::TakeChanges()
    $changes.Contains('[HKEY_CURRENT_USER\Software\NeoDesk Test]')
    $changes.Contains('"Count"=dword:00000001')
    $changes.Contains('"DisplayVersion"=-')
    $changes -match '\[-HKEY_LOCAL_MACHINE\\Software\\.*\\Cafe\]'
}

# Files
Check 'a listed folder as texts' 'sub | a.txt | Installer-64.exe' { Get-ChildItem $env:TOOLS | ForEach-Object { "$_" } }
Check 'named files as texts' "$env:TOOLS/a.txt" { Get-ChildItem "$env:TOOLS\a.txt" | ForEach-Object { "$_" } }
Check 'files of a wildcard as texts' "$env:TOOLS/a.txt" { Get-ChildItem "$env:TOOLS\*.txt" | ForEach-Object { "$_" } }
Check 'chosen files as texts' "$env:TOOLS/a.txt | $env:TOOLS/sub/b.txt" {
    Get-ChildItem $env:TOOLS -Include *.txt -Recurse | ForEach-Object { "$_" } | Sort-Object
}
Check 'one of two installers deleted' 'sub | a.txt' {
    Get-ChildItem "$env:TOOLS\$missing32", "$env:TOOLS\Installer-64.exe" | ForEach-Object { Remove-Item $_ -ea 0 }
    (Get-ChildItem $env:TOOLS).Name
}
Check 'the folders in a folder' 'sub' { (Get-ChildItem $env:TOOLS -ad).Name }
Check 'folders by attribute' 'sub' { (Get-ChildItem $env:TOOLS -Attributes Directory).Name }
Check 'files of a kind, also in folders' 'a.txt | b.txt' { (Get-ChildItem $env:TOOLS *.txt -Recurse).Name | Sort-Object }
Check 'a file moved over the one that a wildcard finds' 'new | False' {
    Set-Content "$env:TOOLS\sub\old.crt" 'old'
    Set-Content "$env:TOOLS\new.crt" 'new'
    Move-Item -Path "$env:TOOLS\new.crt" -Destination "$env:TOOLS\s*\old.crt" -Force
    Get-Content "$env:TOOLS\sub\old.crt"
    Test-Path "$env:TOOLS\new.crt"
}
Check 'an error that stops the script' 'stopped | stopped | went on' {
    $ErrorActionPreference = 'Stop'
    try { Move-Item "$env:TOOLS\nothing" "$env:TOOLS\sub" } catch { 'stopped' }
    try { mkdir "$env:TOOLS\sub" } catch { 'stopped' }
    Move-Item "$env:TOOLS\nothing" "$env:TOOLS\sub" -ErrorAction SilentlyContinue
    'went on'
}
Check 'drive C' 'True' { Test-Path 'C:\Program Files\TestApp' }
Check 'the short names' 'True | False' { mkdir "$env:TOOLS\new" | Out-Null; Test-Path "$env:TOOLS\new"; rm "$env:TOOLS\new"; Test-Path "$env:TOOLS\new" }
Check 'Windows folders' "$drive/Program Files | $drive/ProgramData/Microsoft/Windows/Start Menu/Programs" {
    [Environment]::GetFolderPath('ProgramFiles')
    [System.Environment]::GetFolderPath([System.Environment+SpecialFolder]::CommonPrograms)
}

# The PC
Check 'the version of Windows' '10.0.26100.0 | Windows 11 | Microsoft Windows 11 Pro | 26100 | 64-bit' {
    [Environment]::OSVersion.Version
    Get-OSName
    $system = Get-WmiObject Win32_OperatingSystem
    $system.Caption, $system.BuildNumber, $system.OSArchitecture
}
Check 'administrator' 'False | True | BUILTIN\Administrators' {
    $user = [Security.Principal.WindowsIdentity]::GetCurrent()
    $user.IsSystem
    (New-Object Security.Principal.WindowsPrincipal($user)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    $group = New-Object System.Security.Principal.SecurityIdentifier([System.Security.Principal.WellKnownSidType]::BuiltinAdministratorsSid, $null)
    $group.Translate([System.Security.Principal.NTAccount]).Value
}
Check 'how installers may end' 'True | True | False' {
    Test-NeoDeskValidExitCode -ExitCode 0 -ValidExitCodes @(0)
    Test-NeoDeskValidExitCode -ExitCode 194 -ValidExitCodes @(0, 3010)
    Test-NeoDeskValidExitCode -ExitCode 67 -ValidExitCodes @(0, 3010)
}

# Installers
$env:WINELOADER = "$env:TOOLS/wine"
$env:WINESERVER = '/usr/bin/true'
Set-Content "$env:TOOLS/setup.exe" 'stub'
Check 'an installer that leaves its program open' 'True' {
    Set-Content $env:WINELOADER "#!/bin/sh`nsleep 30 &`necho `$! > '$env:TOOLS/open'`nexit 0"
    chmod +x $env:WINELOADER
    $time = [System.Diagnostics.Stopwatch]::StartNew()
    Install-ChocolateyInstallPackage -PackageName test -FileType exe -File "$env:TOOLS\setup.exe" -SilentArgs '/S'
    $time.Elapsed.TotalSeconds -lt 20
    Stop-Process -Id (Get-Content "$env:TOOLS/open") -ErrorAction SilentlyContinue
}
Check 'an installer that fails' 'True' {
    Set-Content $env:WINELOADER "#!/bin/sh`nexit 67"
    try { Install-ChocolateyInstallPackage -PackageName test -FileType exe -File "$env:TOOLS\setup.exe" -SilentArgs '/S' }
    catch { $_.Exception.Message.Contains('exit code 67') }
}

if ($failed) { throw "$failed differ" }
'ALL-AS-ON-WINDOWS'
