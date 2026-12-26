# Installs, runs, stops and uninstalls in a temporary folder. The Windows apps list entry is real for a moment, and must be gone after.
param([string]$Setup)
$ErrorActionPreference = 'Stop'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\TwinDeskLite'
if (Test-Path $key) { Write-Output 'not run: TwinDesk Lite is installed here'; exit 3 }
$t = Join-Path (Get-Item -LiteralPath ([Environment]::GetFolderPath('LocalApplicationData') + '\Temp')).FullName ('tdsetup-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$env:LOCALAPPDATA = "$t\Local"; $env:APPDATA = "$t\Roaming"; $env:TDLITE_QUIET = '1'; $env:TDLITE_NO_INPUT = '1'; $env:TDLITE_PORT = '47995'; $env:TDLITE_UI_PORT = '47996'
New-Item -ItemType Directory -Force "$t\Local", "$t\Roaming\Microsoft\Windows\Start Menu\Programs" | Out-Null
$exe = "$t\Local\Programs\TwinDeskLite\TwinDeskLite.exe"; $lnk = "$t\Roaming\Microsoft\Windows\Start Menu\Programs\TwinDesk Lite.lnk"
function Assert-That($ok, $what) { if (-not $ok) { throw "FAIL $what" }; Write-Output "ok  $what" }
try {
  Start-Process $Setup 'install --quiet' -Wait
  Assert-That (Test-Path $exe) 'installed'
  Assert-That ((New-Object -ComObject WScript.Shell).CreateShortcut($lnk).TargetPath -eq $exe) ("Start Menu shortcut -> " + (New-Object -ComObject WScript.Shell).CreateShortcut($lnk).TargetPath)
  Assert-That ((Get-ItemProperty $key).UninstallString -eq "`"$exe`" uninstall") 'in the Windows apps list'
  $p = Start-Process $exe 'run --hidden' -PassThru; Start-Sleep 5; $p.Refresh()
  Assert-That (-not $p.HasExited) ('runs: {0:n1} MB private, {1:n1} MB working set, {2:n0} ms CPU in 5 s' -f ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB), $p.TotalProcessorTime.TotalMilliseconds)
  $second = Start-Process $exe -PassThru; Assert-That ($second.WaitForExit(5000) -and -not $p.HasExited) 'started twice: still one'
  Start-Process $Setup 'install --quiet' -Wait; Assert-That ($p.HasExited -and (Test-Path $exe)) 'updating stops the running one'
  $p = Start-Process $exe 'run --hidden' -PassThru; Start-Sleep 1
  Start-Process $exe 'uninstall --quiet' -Wait; Start-Sleep 4
  Assert-That ($p.HasExited) 'uninstalling stops it'
  Assert-That (-not (Test-Path "$t\Local\Programs\TwinDeskLite") -and -not (Test-Path $lnk) -and -not (Test-Path $key) -and -not (Test-Path "$t\Local\TwinDeskLite")) 'nothing is left'
} finally {
  if ((Get-ItemProperty $key -ErrorAction SilentlyContinue).InstallLocation -like "$t*") { Remove-Item -Recurse $key }
  Get-Process TwinDeskLite -ErrorAction SilentlyContinue | Where-Object Path -eq $exe | Stop-Process -Force
  Remove-Item -Recurse -Force $t -ErrorAction SilentlyContinue
}
