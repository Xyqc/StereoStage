[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'diagnostics\PhoenixAudioProcess'),
    [switch]$IncludeMediaChildImages
)

$ErrorActionPreference = 'Stop'
$ModulePattern = '(?i)(discord_media|media_core|media_engine|opus|webrtc|krisp|rnnoise|audio.?process)'
$ProcessNamePattern = '(?i)(^discord(?:ptb|canary)?\.exe$|discord_media|media_process|oop.?media)'
$CommandPattern = '(?i)(discord-media|oop-media|media_process|--pipe|media engine)'

New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$ModuleOutput = Join-Path $OutputDirectory 'Modules'
$FileOutput = Join-Path $OutputDirectory 'CandidateFiles'
$LogOutput = Join-Path $OutputDirectory 'RelevantLogs'
New-Item -ItemType Directory -Force -Path $ModuleOutput, $FileOutput, $LogOutput | Out-Null

$Report = New-Object System.Collections.Generic.List[string]
$ProcessReport = New-Object System.Collections.Generic.List[string]
$ModuleReport = New-Object System.Collections.Generic.List[string]
$Copied = @{}
$Selected = @{}

$Report.Add('StereoStage Phoenix audio-process diagnostics')
$Report.Add(('Collected: {0:o}' -f (Get-Date)))
$Report.Add(('OS: {0}' -f [Environment]::OSVersion.VersionString))
$Report.Add(('64-bit OS: {0}' -f [Environment]::Is64BitOperatingSystem))
$Report.Add(('Include media child executable images: {0}' -f [bool]$IncludeMediaChildImages))
$Report.Add('')

try {
    $AllProcesses = @(Get-CimInstance Win32_Process -ErrorAction Stop)
} catch {
    throw "Could not enumerate Windows processes through CIM: $($_.Exception.Message)"
}

# Select normal Discord Phoenix roots, then walk their descendant tree. The media
# worker can use Discord.exe itself with a worker/pipe command line, so names alone
# are not enough to identify it.
$Roots = @($AllProcesses | Where-Object {
    $_.Name -match '(?i)^discord(?:ptb|canary)?\.exe$' -and
    $_.ExecutablePath -and
    $_.ExecutablePath -match '(?i)\\phoenix[^\\]*\\discord\.exe$' -and
    $_.CommandLine -notmatch '(?i)(--type=|--pipe|discord-media|oop-media)'
})
if ($Roots.Count -eq 0) {
    # Fallback to Discord processes that do not advertise a Chromium/Phoenix
    # child-process mode. Do not promote --pipe workers to roots.
    $Roots = @($AllProcesses | Where-Object {
        $_.Name -match '(?i)^discord(?:ptb|canary)?\.exe$' -and
        $_.CommandLine -notmatch '(?i)(--type=|--pipe|discord-media|oop-media)'
    })
}
foreach ($RootProcess in $Roots) { $Selected[[int]$RootProcess.ProcessId] = $RootProcess }

$Changed = $true
$Pass = 0
while ($Changed -and $Pass -lt 12 -and $Selected.Count -lt 200) {
    $Changed = $false
    $Pass++
    foreach ($Candidate in $AllProcesses) {
        $CandidatePid = [int]$Candidate.ProcessId
        $ParentPid = [int]$Candidate.ParentProcessId
        if (-not $Selected.ContainsKey($CandidatePid) -and $Selected.ContainsKey($ParentPid)) {
            $Selected[$CandidatePid] = $Candidate
            $Changed = $true
        }
    }
}

# Include explicitly named media workers even if Windows no longer reports their
# parent (for example, after a launcher hand-off).
foreach ($Candidate in $AllProcesses) {
    if ($Candidate.Name -match '(?i)(discord_media|media_process|oop.?media)' -and
        -not $Selected.ContainsKey([int]$Candidate.ProcessId)) {
        $Selected[[int]$Candidate.ProcessId] = $Candidate
    }
}

$ProcessRows = @($Selected.Values | Sort-Object ParentProcessId, ProcessId)
$Report.Add(('Selected process count: {0}' -f $ProcessRows.Count))
$Report.Add('Process tree snapshot:')
foreach ($ProcessRow in $ProcessRows) {
    $Line = 'PID={0} PPID={1} Name={2} Path={3} CommandLine={4}' -f `
        $ProcessRow.ProcessId, $ProcessRow.ParentProcessId, $ProcessRow.Name, $ProcessRow.ExecutablePath, $ProcessRow.CommandLine
    $ProcessReport.Add($Line)
    $Report.Add($Line)
}
if ($ProcessRows.Count -eq 0) {
    $Report.Add('No Discord Phoenix process was found. Start Phoenix and rerun while it is open.')
}

# Enumerate loaded modules of Discord/media-related processes. Copy only modules
# whose names indicate media/audio/codec functionality; unrelated Discord modules
# are listed only when they match this filter.
foreach ($ProcessRow in $ProcessRows) {
    $IsLikelyMediaProcess = ($ProcessRow.Name -match '(?i)(media|discord)' -or $ProcessRow.CommandLine -match $CommandPattern)
    if (-not $IsLikelyMediaProcess) { continue }
    try {
        $Loaded = @(Get-Process -Id ([int]$ProcessRow.ProcessId) -ErrorAction Stop).Modules
        foreach ($Module in $Loaded) {
            $ModulePath = [string]$Module.FileName
            if (-not $ModulePath -or [System.IO.Path]::GetFileName($ModulePath) -notmatch $ModulePattern) { continue }
            if (-not (Test-Path -LiteralPath $ModulePath -PathType Leaf)) { continue }

            $Item = Get-Item -LiteralPath $ModulePath
            $Hash = (Get-FileHash -LiteralPath $ModulePath -Algorithm SHA256).Hash
            $Version = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($ModulePath)
            $ModuleReport.Add(('PID={0} Process={1} Module={2} Base={3} Size={4} SHA256={5} FileVersion={6} ProductVersion={7}' -f `
                $ProcessRow.ProcessId, $ProcessRow.Name, $ModulePath, $Module.BaseAddress, $Item.Length, $Hash, $Version.FileVersion, $Version.ProductVersion))

            if (-not $Copied.ContainsKey($Hash)) {
                $SafeName = ('{0}_{1}' -f $Hash.Substring(0,12), [System.IO.Path]::GetFileName($ModulePath))
                Copy-Item -LiteralPath $ModulePath -Destination (Join-Path $ModuleOutput $SafeName) -Force
                $Copied[$Hash] = $ModulePath
            }
        }
    } catch {
        $ModuleReport.Add(('PID={0} Name={1} ModuleEnumerationError={2}' -f $ProcessRow.ProcessId, $ProcessRow.Name, $_.Exception.Message))
    }
}

$Report.Add('')
$Report.Add('Matching loaded media/audio modules:')
foreach ($Line in $ModuleReport) { $Report.Add($Line) }
if ($ModuleReport.Count -eq 0) { $Report.Add('No matching loaded module paths were readable in this snapshot.') }

# Search the active Phoenix install directory for adjacent media/codec binaries.
$InstallRoots = @()
foreach ($ProcessRow in $ProcessRows) {
    if ($ProcessRow.ExecutablePath -and (Test-Path -LiteralPath $ProcessRow.ExecutablePath)) {
        $InstallRoots += Split-Path -Parent $ProcessRow.ExecutablePath
    }
}
$InstallRoots = @($InstallRoots | Select-Object -Unique)
$CandidateFiles = @()
foreach ($InstallRoot in $InstallRoots) {
    foreach ($Pattern in @('discord_media*.dll','discord_media*.exe','*media*engine*.dll','*media*engine*.exe','*opus*.dll','*webrtc*.dll','*krisp*.dll')) {
        try {
            $CandidateFiles += Get-ChildItem -LiteralPath $InstallRoot -Filter $Pattern -File -Recurse -ErrorAction SilentlyContinue
        } catch { }
    }
}
$CandidateFiles = @($CandidateFiles | Sort-Object FullName -Unique)
$Report.Add('')
$Report.Add('Media/codec candidate files beside the active install:')
foreach ($File in $CandidateFiles) {
    try {
        $Hash = (Get-FileHash -LiteralPath $File.FullName -Algorithm SHA256).Hash
        $Report.Add(('File={0} Size={1} SHA256={2}' -f $File.FullName, $File.Length, $Hash))
        if (-not $Copied.ContainsKey($Hash)) {
            $SafeName = ('{0}_{1}' -f $Hash.Substring(0,12), $File.Name)
            Copy-Item -LiteralPath $File.FullName -Destination (Join-Path $FileOutput $SafeName) -Force
            $Copied[$Hash] = $File.FullName
        }
    } catch {
        $Report.Add(('File={0} Error={1}' -f $File.FullName, $_.Exception.Message))
    }
}
if ($CandidateFiles.Count -eq 0) { $Report.Add('No additional media/codec candidate files found beside the active install.') }

# Optionally include the executable image of a separate media worker. This is
# opt-in because Phoenix may use Discord.exe as both the GUI and worker image.
if ($IncludeMediaChildImages) {
    foreach ($ProcessRow in $ProcessRows) {
        $IsWorker = ($ProcessRow.Name -match '(?i)(media|oop)' -or $ProcessRow.CommandLine -match $CommandPattern)
        if (-not $IsWorker -or -not $ProcessRow.ExecutablePath -or -not (Test-Path -LiteralPath $ProcessRow.ExecutablePath)) { continue }
        $IsRoot = $false
        foreach ($RootProcess in $Roots) { if ([int]$RootProcess.ProcessId -eq [int]$ProcessRow.ProcessId) { $IsRoot = $true; break } }
        if ($IsRoot) { continue }
        try {
            $ExeItem = Get-Item -LiteralPath $ProcessRow.ExecutablePath
            $ExeHash = (Get-FileHash -LiteralPath $ProcessRow.ExecutablePath -Algorithm SHA256).Hash
            $Report.Add(('WorkerImage PID={0} Path={1} Size={2} SHA256={3}' -f $ProcessRow.ProcessId, $ProcessRow.ExecutablePath, $ExeItem.Length, $ExeHash))
            if ($ExeItem.Length -le 300MB -and -not $Copied.ContainsKey($ExeHash)) {
                $SafeName = ('{0}_{1}' -f $ExeHash.Substring(0,12), $ExeItem.Name)
                Copy-Item -LiteralPath $ProcessRow.ExecutablePath -Destination (Join-Path $FileOutput $SafeName) -Force
                $Copied[$ExeHash] = $ProcessRow.ExecutablePath
            } elseif ($ExeItem.Length -gt 300MB) {
                $Report.Add('Worker image exceeds 300 MB and was not copied; path, size and hash are recorded above.')
            }
        } catch {
            $Report.Add(('WorkerImage PID={0} Error={1}' -f $ProcessRow.ProcessId, $_.Exception.Message))
        }
    }
}

# Collect only media-related lines from known Phoenix log folders; avoid packaging
# full Discord logs, which can contain unrelated account/session metadata.
$LogRoots = @(
    (Join-Path $env:LOCALAPPDATA 'Discord-PhoenixData\logs'),
    (Join-Path $env:LOCALAPPDATA 'Discord\phoenix\logs'),
    (Join-Path $env:LOCALAPPDATA 'Discord\logs')
)
$LogFiles = @()
foreach ($LogRoot in $LogRoots) {
    if (Test-Path -LiteralPath $LogRoot -PathType Container) {
        try { $LogFiles += Get-ChildItem -LiteralPath $LogRoot -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -match '(?i)(libdiscord|discord_media|media)' } } catch { }
    }
}
$LogFiles = @($LogFiles | Sort-Object FullName -Unique)
foreach ($LogFile in $LogFiles) {
    try {
        $Relevant = @(Get-Content -LiteralPath $LogFile.FullName -ErrorAction Stop | Where-Object { $_ -match '(?i)(media engine|discord_media|oop-media|discord-media|--pipe|opus|audio capture|microphone)' } | Select-Object -Last 1500)
        if ($Relevant.Count -gt 0) {
            $LogName = [System.IO.Path]::GetFileName($LogFile.FullName)
            $SafeLogName = ('{0}_{1}' -f ([Math]::Abs($LogFile.FullName.GetHashCode())), $LogName)
            $Relevant | Set-Content -LiteralPath (Join-Path $LogOutput $SafeLogName) -Encoding UTF8
            $Report.Add(('FilteredLog={0} MatchingLines={1}' -f $LogFile.FullName, $Relevant.Count))
        }
    } catch {
        $Report.Add(('LogReadError={0} Error={1}' -f $LogFile.FullName, $_.Exception.Message))
    }
}
if ($LogFiles.Count -eq 0) { $Report.Add('No known Phoenix media log files found. Process/module metadata was still collected.') }

$ReportPath = Join-Path $OutputDirectory 'BuildReport.txt'
$Report | Set-Content -LiteralPath $ReportPath -Encoding UTF8
$ProcessReport | Set-Content -LiteralPath (Join-Path $OutputDirectory 'Processes.txt') -Encoding UTF8
$ModuleReport | Set-Content -LiteralPath (Join-Path $OutputDirectory 'MediaModules.txt') -Encoding UTF8

$ZipPath = Join-Path (Split-Path -Parent $OutputDirectory) 'PhoenixAudioProcess-Diagnostics.zip'
if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
Compress-Archive -Path (Join-Path $OutputDirectory '*') -DestinationPath $ZipPath -CompressionLevel Optimal -Force

Write-Host ($Report -join [Environment]::NewLine)
Write-Host ''
Write-Host "Diagnostics package: $ZipPath" -ForegroundColor Green
Write-Host 'The package contains process command lines, matching media-module metadata/binaries, and filtered media log lines.' -ForegroundColor Yellow
Write-Host 'Review the archive before sharing it. Use -IncludeMediaChildImages only if the report shows a separate media worker executable.' -ForegroundColor Yellow
