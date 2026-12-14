<#
.SYNOPSIS
  Make the Rust tools open in place of the built-in ones, or undo that.
  Everything here is a plain, documented, reversible registry setting that
  you apply yourself; the programs never write the registry on their own.

.DESCRIPTION
  -Install   Task Manager and Event Viewer: registers the Rust program as the
             "Debugger" for taskmgr.exe / eventvwr.exe under Image File
             Execution Options, so Ctrl+Shift+Esc, Ctrl+Alt+Del > Task
             Manager, the Start menu, Win+X and "Run > eventvwr" open the
             Rust program instead (needs an elevated PowerShell).
             Explorer: adds "Open in Rust Explorer" to the right-click menu
             of folders, folder backgrounds and drives for the current user
             only (no elevation). explorer.exe itself is never redirected:
             it is also the desktop and taskbar, and replacing it breaks
             the shell.
  -Restore   Removes exactly what -Install added, nothing else.
  -Status    Shows what is currently set.

  Pick parts with -TaskManager, -EventViewer, -ExplorerMenu; with none
  given, all three are meant.

.PARAMETER BinDir
  Folder holding rust-task-manager.exe, rust-explorer.exe and
  rust-eventviewer.exe. Defaults to .\target\release. Use a permanent folder
  (for example C:\Tools\rust-win-alt): if the files move, run -Restore
  first or Task Manager will fail to open until you do.

.EXAMPLE
  # From an elevated PowerShell in the repository:
  .\scripts\make-default.ps1 -Install -BinDir C:\Tools\rust-win-alt
  .\scripts\make-default.ps1 -Status
  .\scripts\make-default.ps1 -Restore

.NOTES
  The Image File Execution Options "Debugger" value is the same mechanism
  Sysinternals Process Explorer uses for its "Replace Task Manager" option.
  Because malware also abuses that key, some security products warn about
  any change to it. If yours does, keep only -ExplorerMenu and start the
  other two from pinned shortcuts instead.
#>
[CmdletBinding(DefaultParameterSetName = "Status")]
param(
    [Parameter(ParameterSetName = "Install", Mandatory = $true)] [switch] $Install,
    [Parameter(ParameterSetName = "Restore", Mandatory = $true)] [switch] $Restore,
    [Parameter(ParameterSetName = "Status")] [switch] $Status,
    [switch] $TaskManager,
    [switch] $EventViewer,
    [switch] $ExplorerMenu,
    [string] $BinDir = (Join-Path (Split-Path $PSScriptRoot -Parent) "target\release")
)

$ErrorActionPreference = "Stop"
if (-not ($TaskManager -or $EventViewer -or $ExplorerMenu)) {
    $TaskManager = $true; $EventViewer = $true; $ExplorerMenu = $true
}

$Ifeo = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options"
$MenuKeys = @(
    "HKCU:\Software\Classes\Directory\shell\RustWinAlt.Explorer",
    "HKCU:\Software\Classes\Directory\Background\shell\RustWinAlt.Explorer",
    "HKCU:\Software\Classes\Drive\shell\RustWinAlt.Explorer"
)
$Redirects = @()
if ($TaskManager) { $Redirects += @{ Native = "taskmgr.exe";  Ours = "rust-task-manager.exe"; Label = "Task Manager" } }
if ($EventViewer) { $Redirects += @{ Native = "eventvwr.exe"; Ours = "rust-eventviewer.exe";  Label = "Event Viewer" } }

function Test-Admin {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    (New-Object Security.Principal.WindowsPrincipal $id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Get-Exe([string] $Name) {
    $p = Join-Path $BinDir $Name
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw "$p not found. Build first or pass -BinDir." }
    (Resolve-Path -LiteralPath $p).Path
}

function Get-Debugger([string] $Native) {
    $k = Join-Path $Ifeo $Native
    if (Test-Path -LiteralPath $k) { (Get-ItemProperty -LiteralPath $k -ErrorAction SilentlyContinue).Debugger } else { $null }
}

function Show-Status {
    foreach ($r in @(
        @{ Native = "taskmgr.exe";  Label = "Task Manager" },
        @{ Native = "eventvwr.exe"; Label = "Event Viewer" })) {
        $d = Get-Debugger $r.Native
        if ($d) { "{0,-14} redirected to {1}" -f $r.Label, $d } else { "{0,-14} built-in" -f $r.Label }
    }
    $menu = Test-Path -LiteralPath $MenuKeys[0]
    "{0,-14} {1}" -f "Explorer menu", $(if ($menu) { "'Open in Rust Explorer' present (current user)" } else { "not added" })
}

switch ($PSCmdlet.ParameterSetName) {
    "Install" {
        if ($Redirects.Count -gt 0 -and -not (Test-Admin)) {
            throw "Redirecting Task Manager / Event Viewer writes HKLM: run this from an elevated PowerShell, or pass only -ExplorerMenu."
        }
        foreach ($r in $Redirects) {
            $exe = Get-Exe $r.Ours
            $existing = Get-Debugger $r.Native
            if ($existing -and ($existing -notlike "*$($r.Ours)*")) {
                Write-Warning "$($r.Label): another Debugger is already set ($existing). Left unchanged; remove it first if you want the Rust program there."
                continue
            }
            $k = Join-Path $Ifeo $r.Native
            New-Item -Path $k -Force | Out-Null
            Set-ItemProperty -LiteralPath $k -Name Debugger -Value "`"$exe`"" -Type String
            "$($r.Label): now opens $exe"
        }
        if ($ExplorerMenu) {
            $exe = Get-Exe "rust-explorer.exe"
            foreach ($k in $MenuKeys) {
                New-Item -Path $k -Force | Out-Null
                Set-ItemProperty -LiteralPath $k -Name "MUIVerb" -Value "Open in Rust Explorer" -Type String
                Set-ItemProperty -LiteralPath $k -Name "Icon" -Value "`"$exe`"" -Type String
                New-Item -Path (Join-Path $k "command") -Force | Out-Null
                Set-ItemProperty -LiteralPath (Join-Path $k "command") -Name "(default)" -Value "`"$exe`" `"%V`"" -Type String
            }
            "Explorer: 'Open in Rust Explorer' added to the folder, background and drive menus (under 'Show more options' on Windows 11)."
        }
    }
    "Restore" {
        if ($Redirects.Count -gt 0 -and -not (Test-Admin)) {
            throw "Removing the Task Manager / Event Viewer redirect writes HKLM: run this from an elevated PowerShell, or pass only -ExplorerMenu."
        }
        foreach ($r in $Redirects) {
            $existing = Get-Debugger $r.Native
            $k = Join-Path $Ifeo $r.Native
            if ($existing -and ($existing -like "*$($r.Ours)*")) {
                Remove-ItemProperty -LiteralPath $k -Name Debugger
                $left = Get-Item -LiteralPath $k
                if ($left.ValueCount -eq 0 -and $left.SubKeyCount -eq 0) { Remove-Item -LiteralPath $k }
                "$($r.Label): built-in restored"
            } elseif ($existing) {
                Write-Warning "$($r.Label): Debugger points elsewhere ($existing); not touched."
            } else {
                "$($r.Label): nothing to restore"
            }
        }
        if ($ExplorerMenu) {
            foreach ($k in $MenuKeys) { if (Test-Path -LiteralPath $k) { Remove-Item -LiteralPath $k -Recurse } }
            "Explorer: menu entry removed"
        }
    }
    default { Show-Status }
}
