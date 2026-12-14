param([Parameter(Mandatory)][ValidateSet('install', 'update', 'uninstall')][string]$Phase)

$ErrorActionPreference = 'Stop'
$app = "$env:LOCALAPPDATA\Programs\Ripple"
$shortcut = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Ripple.lnk"

function Get-InstalledRipple {
    Get-Process ripple -ErrorAction SilentlyContinue | Where-Object Path -eq "$app\ripple.exe"
}

if ($Phase -ne 'install' -and -not (Get-InstalledRipple)) {
    throw "Ripple must be running before $Phase"
}

$exe = if ($Phase -eq 'uninstall') { "$app\unins000.exe" } else { (Get-Item out/Ripple-*-Setup-*.exe).FullName }
$argsList = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CURRENTUSER', "/LOG=`"$PWD\out\smoke-$Phase.log`""
$p = Start-Process $exe -ArgumentList $argsList -PassThru
if (-not $p.WaitForExit(120000)) {
    $p.Kill($true)
    throw "$exe did not finish"
}
if ($p.ExitCode -ne 0) { throw "$exe exited with code $($p.ExitCode)" }

if ($Phase -eq 'uninstall') {
    # The uninstaller finishes from a copy of itself, so its files can outlast it briefly.
    for ($i = 0; $i -lt 30 -and ((Test-Path $app) -or (Test-Path $shortcut)); $i++) { Start-Sleep 1 }
    if ((Test-Path $app) -or (Test-Path $shortcut)) { throw "Uninstalling left files behind" }
} else {
    Start-Process $shortcut
    Start-Sleep 5
    if (-not (Get-InstalledRipple)) { throw "The Start menu shortcut did not start Ripple" }
}
