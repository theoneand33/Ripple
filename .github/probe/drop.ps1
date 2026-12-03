param([string]$exe)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force out | Out-Null
$out = (Resolve-Path out).Path
$file = Join-Path $out "dragged.txt"
Set-Content $file "hello"
$p = Start-Process $exe -PassThru -RedirectStandardError (Join-Path $out "ripple.log")
Start-Sleep 20
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing, System.Collections.Specialized -Path .github/probe/Probe.cs
[Probe]::Run($p.Id, $file, $out)
Get-Content (Join-Path $out "probe.log")
Get-ChildItem -Recurse $env:APPDATA, $env:LOCALAPPDATA -Filter prefs.json -ErrorAction SilentlyContinue | Where-Object { $_.FullName -match 'Ripple' } | ForEach-Object { Write-Host "== $($_.FullName)"; (Get-Content $_.FullName -Raw) -split ',' | Select-String 'shelf' }
Get-Content (Join-Path $out "ripple.log") -ErrorAction SilentlyContinue
if (-not $p.HasExited) { Stop-Process $p }
