<#
.SYNOPSIS
  Measure how long a program takes to start and settle, and what it costs
  while idle, so the native Windows tool and the Rust one can be compared
  with the same yardstick.

.DESCRIPTION
  Starts the program, waits until it has had a window for `-SettleSeconds`
  seconds, then samples CPU time and private memory while it sits idle.
  Prints a one-line table row you can paste into an issue or the README.

  Nothing here is special: it is Get-Process in a loop. Run it as the same
  user, on the same machine, back to back, and close other heavy programs.

.EXAMPLE
  # Built-in tools
  .\scripts\measure.ps1 -Path "$env:windir\System32\mmc.exe" -Args "$env:windir\System32\eventvwr.msc" -Name "Event Viewer (native)"
  .\scripts\measure.ps1 -Path "$env:windir\System32\Taskmgr.exe" -Name "Task Manager (native)"
  .\scripts\measure.ps1 -Path "$env:windir\explorer.exe" -Args "/separate,C:\Windows\System32" -Name "Explorer (native)"

  # These tools
  .\scripts\measure.ps1 -Path .\target\release\rust-eventviewer.exe -Name "Event Viewer (rust)"
  .\scripts\measure.ps1 -Path .\target\release\rust-task-manager.exe -Name "Task Manager (rust)"
  .\scripts\measure.ps1 -Path .\target\release\rust-explorer.exe -Args "C:\Windows\System32" -Name "Explorer (rust)"
#>
param(
    [Parameter(Mandatory = $true)] [string] $Path,
    [string] $Args = "",
    [string] $Name = (Split-Path $Path -Leaf),
    [int] $SettleSeconds = 5,
    [int] $IdleSeconds = 10
)

$ErrorActionPreference = "Stop"
$sw = [System.Diagnostics.Stopwatch]::StartNew()
$proc = if ($Args) { Start-Process -FilePath $Path -ArgumentList $Args -PassThru } else { Start-Process -FilePath $Path -PassThru }

# Time to first window: poll MainWindowHandle. mmc.exe hosts Event Viewer, so
# follow the started process; explorer.exe /separate shows up as a new process.
$windowAt = $null
while ($sw.Elapsed.TotalSeconds -lt 60) {
    $proc.Refresh()
    if ($proc.HasExited) { break }
    if ($proc.MainWindowHandle -ne 0) { $windowAt = $sw.Elapsed.TotalSeconds; break }
    Start-Sleep -Milliseconds 50
}
if ($null -eq $windowAt) { Write-Warning "$Name showed no window within 60 s (or exited)"; $windowAt = [double]::NaN }

Start-Sleep -Seconds $SettleSeconds
$proc.Refresh()
$cpuAfterStart = $proc.TotalProcessorTime.TotalMilliseconds
$memAfterStart = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)

Start-Sleep -Seconds $IdleSeconds
$proc.Refresh()
$idleCpu = [math]::Round(($proc.TotalProcessorTime.TotalMilliseconds - $cpuAfterStart) / 1000.0, 2)
$memIdle = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)

"{0,-26} window {1,6:N2} s   cpu to settle {2,7:N0} ms   idle cpu {3,5:N2} s/{4}s   private mem {5,7:N1} MB" -f `
    $Name, $windowAt, $cpuAfterStart, $idleCpu, $IdleSeconds, $memIdle
