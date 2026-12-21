[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string]$PluginPath
)
$ErrorActionPreference = 'Stop'

$ResolvedPath = (Resolve-Path -LiteralPath $PluginPath).Path
if (-not (Test-Path -LiteralPath $ResolvedPath -PathType Leaf)) {
    throw "Plugin file not found: $PluginPath"
}

$Source = [System.IO.File]::ReadAllText($ResolvedPath)
$Matches = [regex]::Matches($Source, 'type\s*:\s*["'']slider["'']')
if ($Matches.Count -eq 0) {
    if ($Source -match 'type\s*:\s*["'']number["'']') {
        Write-Host 'No unsupported slider setting types found. The file already appears patched.' -ForegroundColor Green
        exit 0
    }
    throw 'No slider setting declarations were found. This does not look like the StereoStage plugin file.'
}

$BackupPath = "$ResolvedPath.before-number-setting-fix.bak"
if (-not (Test-Path -LiteralPath $BackupPath)) {
    Copy-Item -LiteralPath $ResolvedPath -Destination $BackupPath
}

$Fixed = [regex]::Replace($Source, 'type\s*:\s*["'']slider["'']', 'type: "number"')
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
[System.IO.File]::WriteAllText($ResolvedPath, $Fixed, $Utf8NoBom)

Write-Host "Fixed $($Matches.Count) unsupported slider setting declaration(s)." -ForegroundColor Green
Write-Host "Updated file: $ResolvedPath"
Write-Host "Backup:      $BackupPath"
Write-Host 'The native SHA-256 value and all other plugin contents were preserved.' -ForegroundColor Cyan
