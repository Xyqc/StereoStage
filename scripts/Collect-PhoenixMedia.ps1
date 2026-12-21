[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'diagnostics\PhoenixMediaBuild')
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$Report = New-Object System.Collections.Generic.List[string]
$Report.Add('StereoStage Phoenix media build report')
$Report.Add(('Collected: {0:o}' -f (Get-Date)))
$Report.Add(('OS: {0}' -f [Environment]::OSVersion.VersionString))
$Report.Add(('64-bit OS: {0}' -f [Environment]::Is64BitOperatingSystem))

$ProcessRows = @()
try {
    $ProcessRows = Get-CimInstance Win32_Process -Filter "Name='Discord.exe' OR Name='discord.exe' OR Name='DiscordCanary.exe' OR Name='DiscordPTB.exe'" -ErrorAction Stop
} catch {
    $Report.Add(('Process query warning: {0}' -f $_.Exception.Message))
}
$SearchRoots = New-Object System.Collections.Generic.List[string]
foreach ($Process in $ProcessRows) {
    if ($Process.ExecutablePath) {
        $Report.Add(('Process: {0} | PID: {1}' -f $Process.ExecutablePath, $Process.ProcessId))
        $SearchRoots.Add((Split-Path -Parent $Process.ExecutablePath))
    }
}
foreach ($Candidate in @(
    (Join-Path $env:LOCALAPPDATA 'Discord'),
    (Join-Path $env:LOCALAPPDATA 'DiscordPTB'),
    (Join-Path $env:LOCALAPPDATA 'DiscordCanary'),
    (Join-Path $env:LOCALAPPDATA 'DiscordDevelopment')
)) {
    if (Test-Path $Candidate) { $SearchRoots.Add($Candidate) }
}
$SearchRoots = $SearchRoots | Select-Object -Unique
$Found = @()
foreach ($Root in $SearchRoots) {
    try {
        $Found += Get-ChildItem -LiteralPath $Root -Filter 'discord_media_core.dll' -File -Recurse -ErrorAction SilentlyContinue
    } catch { }
}
$Found = $Found | Sort-Object FullName -Unique
if (-not $Found) {
    $Report.Add('discord_media_core.dll was not found in the usual Discord Phoenix folders.')
    $Report.Add('This may be a legacy Phoenix build with media code inside Discord.exe, or the application may be installed elsewhere.')
} else {
    foreach ($File in $Found) {
        $Version = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($File.FullName)
        $Hash = (Get-FileHash -LiteralPath $File.FullName -Algorithm SHA256).Hash
        $Report.Add('')
        $Report.Add(('Media DLL: {0}' -f $File.FullName))
        $Report.Add(('File version: {0}' -f $Version.FileVersion))
        $Report.Add(('Product version: {0}' -f $Version.ProductVersion))
        $Report.Add(('Size: {0} bytes' -f $File.Length))
        $Report.Add(('SHA-256: {0}' -f $Hash))
        $Destination = Join-Path $OutputDirectory ('discord_media_core_' + $Hash.Substring(0,12) + '.dll')
        Copy-Item -LiteralPath $File.FullName -Destination $Destination -Force
        $Report.Add(('Copied to: {0}' -f $Destination))
    }
}
$ReportPath = Join-Path $OutputDirectory 'BuildReport.txt'
$Report | Set-Content -LiteralPath $ReportPath -Encoding UTF8
$ZipPath = Join-Path (Split-Path -Parent $OutputDirectory) 'PhoenixMediaBuild-Diagnostics.zip'
if (Test-Path $ZipPath) { Remove-Item $ZipPath -Force }
Compress-Archive -Path (Join-Path $OutputDirectory '*') -DestinationPath $ZipPath -Force
Write-Host ($Report -join [Environment]::NewLine)
Write-Host ''
Write-Host "Diagnostics package: $ZipPath" -ForegroundColor Green
