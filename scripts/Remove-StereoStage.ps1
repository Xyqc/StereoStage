[CmdletBinding()]
param(
    [string]$SunbirdHome = ''
)
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSScriptRoot
$HashFile = Join-Path $ProjectRoot 'dist\stereo-stage.sha256'
if (-not (Test-Path -LiteralPath $HashFile)) {
    Write-Host 'No generated hash file found. Remove StereoStage from Settings > Sunbird > Plugins first; no native file was removed.' -ForegroundColor Yellow
    exit 0
}
$Hash = (Get-Content -LiteralPath $HashFile -Raw).Trim().ToLowerInvariant()
if ($Hash -notmatch '^[0-9a-f]{64}$') { throw 'The saved SHA-256 file is invalid. No native file was removed.' }

$Homes = @()
if ($SunbirdHome) {
    if (-not (Test-Path -LiteralPath $SunbirdHome -PathType Container)) { throw "SunbirdHome does not exist: $SunbirdHome" }
    $Homes = @((Resolve-Path -LiteralPath $SunbirdHome).Path)
} else {
    $Roots = @(Get-ChildItem -LiteralPath $env:LOCALAPPDATA -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^Discord($|[- ])|^Discord-PhoenixData' } |
        ForEach-Object { $_.FullName })
    $Candidates = foreach ($root in $Roots) {
        Join-Path $root 'phoenix\sunbird'
        Join-Path $root 'sunbird'
    }
    $Homes = @($Candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Container } | Select-Object -Unique)
}

$Removed = 0
foreach ($RuntimeHome in $Homes) {
    $PluginDir = Join-Path $RuntimeHome 'plugins'
    $HasPlugin = $false
    if (Test-Path -LiteralPath $PluginDir) {
        foreach ($File in (Get-ChildItem -LiteralPath $PluginDir -Filter '*.js' -File -Recurse -ErrorAction SilentlyContinue)) {
            $Content = Get-Content -LiteralPath $File.FullName -Raw -ErrorAction SilentlyContinue
            if ($Content -match [regex]::Escape($Hash) -and $Content.Contains('stereostage.invalid/stereo_stage_native.dll')) { $HasPlugin = $true; break }
        }
    }
    if (-not $HasPlugin -and -not $SunbirdHome) { continue }
    $Dll = Join-Path (Join-Path $RuntimeHome 'native') ("{0}.dll" -f $Hash)
    if (Test-Path -LiteralPath $Dll) {
        Remove-Item -LiteralPath $Dll -Force
        Write-Host "Removed $Dll" -ForegroundColor Green
        $Removed++
    }
}
if ($Removed -eq 0) {
    Write-Host 'No matching StereoStage DLL was found in detected homes. Pass -SunbirdHome with the exact Phoenix runtime home if necessary.' -ForegroundColor Yellow
}
Write-Host 'Remove StereoStage from Settings > Sunbird > Plugins if you have not already done so.'
