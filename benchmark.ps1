param(
    [string]$Track = 'https://music.youtube.com/watch?v=5NV6Rdv1a3I',
    [switch]$LocalControl,
    [switch]$PlaybackOnly,
    [switch]$StartupOnly,
    [switch]$SearchTop,
    [switch]$Theater,
    [switch]$Foreground,
    [string]$CacheFrom,
    [string]$Executable = 'target/release/sona.exe',
    [int]$Samples = 30
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$dir = Join-Path $PSScriptRoot ('.bench/' + [DateTime]::Now.ToString('yyyyMMdd-HHmmss-fff'))
[void][IO.Directory]::CreateDirectory($dir)
if ($CacheFrom) {
    Copy-Item -LiteralPath (Join-Path $CacheFrom 'startup-v1') -Destination $dir -Recurse
}
# Isolate saved tracks from the user's library.
$si = [Diagnostics.ProcessStartInfo]::new((Resolve-Path -LiteralPath $Executable).Path, '--benchmark')
$si.WorkingDirectory = $PSScriptRoot
$si.UseShellExecute = $false
$si.CreateNoWindow = $true
$si.RedirectStandardInput = $true
$si.RedirectStandardOutput = $true
$si.RedirectStandardError = $true
$si.EnvironmentVariables['SONA_BENCH_DIR'] = $dir
if ($Foreground) { $si.EnvironmentVariables['SONA_BENCH_FOREGROUND'] = '1' }
if ($LocalControl) {
    # A quiet 80-second PCM tone isolates the audio backend if online playback fails.
    $rate = 16000; $samplesToWrite = $rate * 80
    $wav = [IO.BinaryWriter]::new([IO.File]::Create((Join-Path $dir 'control.wav')))
    try {
        $wav.Write([Text.Encoding]::ASCII.GetBytes('RIFF')); $wav.Write([int](36 + 2*$samplesToWrite))
        $wav.Write([Text.Encoding]::ASCII.GetBytes('WAVEfmt ')); $wav.Write([int]16)
        $wav.Write([int16]1); $wav.Write([int16]1); $wav.Write([int]$rate); $wav.Write([int](2*$rate))
        $wav.Write([int16]2); $wav.Write([int16]16); $wav.Write([Text.Encoding]::ASCII.GetBytes('data')); $wav.Write([int](2*$samplesToWrite))
        $tone = [byte[]]::new(2*$rate)
        for ($i=0;$i -lt $rate;$i++){ [BitConverter]::GetBytes([int16](300 * [Math]::Sin(2*[Math]::PI*220*$i/$rate))).CopyTo($tone,2*$i) }
        for ($i=0;$i -lt 80;$i++){ $wav.Write($tone) }
    } finally { $wav.Dispose() }
    $si.EnvironmentVariables['SONA_FIXTURE'] = Join-Path $dir 'control.wav'
}
Add-Type -Path (Join-Path $PSScriptRoot 'audio-meter.cs')
$cores = [Environment]::ProcessorCount
$clock = [Diagnostics.Stopwatch]::StartNew()
$app = [Diagnostics.Process]::Start($si)
$stderr = $app.StandardError.ReadToEndAsync()
$script:lineTask = $app.StandardOutput.ReadLineAsync()
$script:events = [Collections.Generic.List[object]]::new()
$measurements = [Collections.Generic.List[object]]::new()
$rows = [Collections.Generic.List[object]]::new()
function Drain {
    while ($script:lineTask.IsCompleted) {
        $line = $script:lineTask.GetAwaiter().GetResult()
        if ($null -eq $line) {break}
        if ($line.StartsWith('{')) {
            $ev = $line | ConvertFrom-Json
            $ev | Add-Member -NotePropertyName observedMs -NotePropertyValue $clock.ElapsedMilliseconds
            $script:events.Add($ev)
        }
        $script:lineTask = $app.StandardOutput.ReadLineAsync()
    }
}
function Await-Event([scriptblock]$Match, [int]$Seconds, [int]$From=0) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt $Seconds) {
        Drain
        for ($j=$From;$j -lt $events.Count;$j++) { if (& $Match $events[$j]) { return $events[$j] } }
        if ($app.HasExited) { throw "App exited ($($app.ExitCode)) $($stderr.GetAwaiter().GetResult())" }
        Start-Sleep -Milliseconds 90
    }
    return $null
}
$script:knownProcesses=@{}
function Tree {
    $all = @(Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,CreationDate)
    $ids = [Collections.Generic.HashSet[int]]::new(); [void]$ids.Add($app.Id)
    $created = @{}
    # Track already-observed descendants until they exit, even if their parent exits first.
    foreach($item in $all) {
        $id=[int]$item.ProcessId
        $created[$id] = $item.CreationDate
        if($knownProcesses.ContainsKey($id) -and $knownProcesses[$id] -eq $item.CreationDate){[void]$ids.Add($id)}
    }
    do {
        $count = $ids.Count
        foreach ($item in $all) {
            $parent = [int]$item.ParentProcessId
            # A reused PID may have belonged to the parent of an older, unrelated process.
            if($ids.Contains($parent) -and $created.ContainsKey($parent) -and $item.CreationDate -ge $created[$parent]) {
                [void]$ids.Add([int]$item.ProcessId)
            }
        }
    } while ($ids.Count -gt $count)
    foreach($item in $all){if($ids.Contains($item.ProcessId)){$knownProcesses[[int]$item.ProcessId]=$item.CreationDate}}
    return ,$ids
}
function Snapshot {
    $ids = Tree
    $procs = @(Get-CimInstance Win32_PerfRawData_PerfProc_Process | Where-Object { $ids.Contains([int]$_.IDProcess) })
    $cpu = @{}; $private=0.0; $commit=0.0
    foreach($proc in $procs){$cpu[[int]$proc.IDProcess]=[double]$proc.PercentProcessorTime; $private+=$proc.WorkingSetPrivate; $commit+=$proc.PrivateBytes}
    if ($procs.Count -eq 0) {throw 'No process performance counters were available'}
    $engines = @(Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUEngine)
    $running = @{}
    foreach($engine in $engines) {
        if($engine.Name -match '^pid_(\d+)_(.+)$' -and $ids.Contains([int]$Matches[1])) { $running[$engine.Name]=[double]$engine.RunningTime }
    }
    $gpuMem=@(Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory | Where-Object { $_.Name -match '^pid_(\d+)_' -and $ids.Contains([int]$Matches[1]) })
    [pscustomobject]@{dedicatedMiB=($gpuMem.DedicatedUsage|Measure-Object -Sum).Sum/1MB;sharedMiB=($gpuMem.SharedUsage|Measure-Object -Sum).Sum/1MB;time=$clock.Elapsed.TotalSeconds;gpuClock=if($engines.Count){[long]$engines[0].Timestamp_Sys100NS};engines=$running;cpu=$cpu;private=$private/1MB;commit=$commit/1MB;ids=$ids}
}
function Measure-Phase([string]$Phase,[int]$N) {
    $last = Snapshot
    for ($s=0;$s -lt $N;$s++){
        Start-Sleep -Milliseconds 750
        $now = Snapshot
        $delta=0.0
        foreach($id in $now.cpu.Keys){if ($last.cpu.ContainsKey($id)) {$delta += [Math]::Max(0,$now.cpu[$id]-$last.cpu[$id])}}
        $gpu=$null
        if($now.gpuClock -gt $last.gpuClock -and $last.gpuClock) {
            $totals=@{}
            foreach($key in $now.engines.Keys) {
                if ($last.engines.ContainsKey($key)) {
                    $engine=$key -replace '^pid_\d+_',''
                    $totals[$engine]+=[Math]::Max(0,$now.engines[$key]-$last.engines[$key])
                }
            }
            $gpu=0.0
            foreach($val in $totals.Values){$gpu=[Math]::Max($gpu,100.0*$val/($now.gpuClock-$last.gpuClock))}
        }
        $peak=$null
        try {$peak=[SonaAudioMeter]::Peak([int[]]$now.ids)} catch { Write-Verbose $_ }
        $seconds = $now.time - $last.time
        $measurements.Add([pscustomobject]@{
            phase = $Phase
            seconds = $seconds
            processes = $now.ids.Count
            cpu = $delta / 1e7 / $seconds / $cores * 100
            gpu = $gpu
            privateMiB = $now.private
            commitMiB = $now.commit
            dedicatedMiB = $now.dedicatedMiB
            sharedMiB = $now.sharedMiB
            audioPeak = $peak
        })
        $last = $now
        Drain
    }
    $part = @($measurements | Where-Object phase -eq $Phase)
    $cpuIntegral = 0.0
    $duration = 0.0
    foreach ($sample in $part) {
        $cpuIntegral += $sample.cpu * $sample.seconds
        $duration += $sample.seconds
    }
    $summary = [pscustomobject]@{
        phase = $Phase
        seconds = [Math]::Round($duration, 1)
        processes = $part[-1].processes
        privateMiB = [Math]::Round(($part.privateMiB | Measure-Object -Average).Average, 1)
        commitMiB = [Math]::Round(($part.commitMiB | Measure-Object -Average).Average, 1)
        cpuPct = [Math]::Round($cpuIntegral / $duration, 2)
        gpuPct = if ($null -ne $part[0].gpu) {[Math]::Round(($part.gpu | Measure-Object -Average).Average, 2)}
        gpuPeakPct = ($part.gpu | Measure-Object -Maximum).Maximum
        dedicatedMiB = [Math]::Round(($part.dedicatedMiB | Measure-Object -Average).Average, 1)
        sharedMiB = [Math]::Round(($part.sharedMiB | Measure-Object -Average).Average, 1)
        audioPeak = ($part.audioPeak | Measure-Object -Maximum).Maximum
    }
    $rows.Add($summary)
    Write-Host ($summary | ConvertTo-Json -Compress)
}
function Await-Playing([int]$From) {
    $played = Await-Event {param($e) $e.event -eq 'state' -and ($e.playing -or (!$e.audioOpen -and $e.status -notlike 'Loading*'))} 85 $From
    if (!$played.playing) {throw "Playback failed. Last state: $(($events | Where-Object event -eq 'state' | Select-Object -Last 1).status)"}
    return $played
}
function Audio-Time {
    $index=$events.Count
    $app.StandardInput.WriteLine('sample')
    $sample=Await-Event {param($e) $e.event -eq 'sample'} 5 $index
    if (!$sample) {throw 'Native media clock unavailable'}
    return $sample
}
function Assert-ActiveWindow {
    if (!$Foreground) {return}
    $index = $events.Count
    $app.StandardInput.WriteLine('inspect-view')
    $view = Await-Event {param($e)$e.event -eq 'view'} 5 $index
    if (!$view.active) {throw 'Sona must be the active window for the foreground benchmark'}
}
function Measure-Startup([string]$Command) {
    Drain
    $index = $events.Count
    $peak = [SonaAudioMeter]::Peak([int[]]@($app.Id))
    if ($peak -gt 0) { throw 'Benchmark audio is already playing' }
    $start = $clock.Elapsed.TotalMilliseconds
    $app.StandardInput.WriteLine($Command)
    do {
        $peak = [SonaAudioMeter]::Peak([int[]]@($app.Id))
        if ($peak -gt 0) {
            $elapsed = [Math]::Round($clock.Elapsed.TotalMilliseconds - $start, 1)
            Write-Host "Windows detected audio after $elapsed ms"
            return (Await-Playing $index)
        }
        Drain
        if ($app.HasExited) { throw "App exited ($($app.ExitCode)) $($stderr.GetAwaiter().GetResult())" }
        Start-Sleep -Milliseconds 3
    } while ($clock.Elapsed.TotalMilliseconds - $start -lt 35000)
    throw "No Windows audio detected. Last state: $(($events | Where-Object event -eq 'state' | Select-Object -Last 1).status)"
}
try {
    if(!(Await-Event {param($e)$e.event -eq 'ready'} 35)){throw 'GPUI did not start'}
    if (!$LocalControl) {
        $app.StandardInput.WriteLine('search Daft Punk Get Lucky')
        $search=Await-Event {param($e)$e.event -eq 'search'} 35
        if (!$search -or $search.count -lt 1) {throw "Catalog search failed. $($search.message)"}
        Write-Host "Search returned $($search.count) songs. First result: $($search.first.title)"
    }
    if ($StartupOnly) { Start-Sleep -Seconds 2 } else { Measure-Phase 'browse' 5 }
    $cmd = if ($LocalControl) {'fixture'} elseif ($SearchTop) {'play-result 0'} else {"play $Track"}
    $played=Measure-Startup $cmd
    $first=Audio-Time
    if ($StartupOnly) {return}
    Assert-ActiveWindow
    if ($Theater) {
        $app.StandardInput.WriteLine('lyrics')
        if (!$LocalControl -and !(Await-Event {param($e)$e.event -eq 'lyrics' -and $e.synced} 28)) {
            throw 'Timed lyrics did not arrive for the Theater benchmark'
        }
        Assert-ActiveWindow
        Measure-Phase 'theater-visible' $Samples
        Assert-ActiveWindow
    }
    if ($Foreground -or $Theater) {
        $app.StandardInput.WriteLine('view home')
        Measure-Phase 'playing-visible' $Samples
        Assert-ActiveWindow
    }
    $app.StandardInput.WriteLine('minimize')
    Start-Sleep -Seconds 3
    Measure-Phase 'playing-minimized' $Samples
    $audible=($rows | Where-Object phase -eq 'playing-minimized').audioPeak -gt 0
    $later=Audio-Time
    if(!$later.playing -or $later.position -le $first.position + 1){throw 'Native media time did not advance'}
    if (!$audible) {throw 'No Windows audio output detected for the app process'}
    if (@($measurements | Where-Object processes -ne 1).Count) {throw 'Unexpected child process in the player tree'}
    if ($PlaybackOnly) {return}
    $index=$events.Count;$app.StandardInput.WriteLine('seek 10')
    if(!(Await-Event {param($e)$e.event -eq 'seeked' -and $e.position -ge $later.position + 9} 12 $index)){throw 'Seek failed'}
    $index=$events.Count;$app.StandardInput.WriteLine('toggle')
    $paused=Await-Event {param($e)$e.event -eq 'state' -and $e.status -eq 'Paused'} 8 $index
    if(!$paused){throw 'Pause failed'}
    Measure-Phase 'paused-warm' 5
    $still=Audio-Time
    if ($still.playing -or [Math]::Abs($still.position-$paused.position) -gt 0.5){throw 'Media clock advanced during pause'}
    if(!(Await-Event {param($e)$e.event -eq 'state' -and $e.status -eq 'Player asleep'} 36 $index)){throw 'Idle release failed'}
    Measure-Phase 'paused-released' 4
    $index=$events.Count;$app.StandardInput.WriteLine('toggle')
    $resumed=Await-Playing $index
    $restored=Audio-Time
    if(!$restored.playing -or [Math]::Abs($restored.position-$still.position) -gt 2){throw 'Cold resume did not restore position'}
    if (!$LocalControl) {
        $queueIndex=if ($search.first.id -ne $played.id) {0} else {1}
        $queued=if ($queueIndex -eq 0) {$search.first} else {$search.second}
        if (!$queued) {throw 'Missing a second search result for the queue check'}
        $app.StandardInput.WriteLine("queue $queueIndex")
        $index=$events.Count
        $jump=[Math]::Floor($restored.duration-$restored.position-1)
        $app.StandardInput.WriteLine("seek $jump")
        if (!(Await-Event {param($e)$e.event -eq 'state' -and $e.status -eq 'Ended'} 15 $index)) {throw 'End of track missing'}
        if (!(Await-Event {param($e)$e.event -eq 'state' -and $e.playing -and $e.id -eq $queued.id} 85 $index)) {throw 'Queued search result did not start'}
        Write-Host "Queue advanced to $($queued.title)"
    }
    Write-Host 'Audio output, seek, pause, idle release and cold resume passed.'
} finally {
    if(!$app.HasExited){
        $app.StandardInput.WriteLine('quit')
        if(!$app.WaitForExit(5000)){$app.Kill($true);$app.WaitForExit()}
    }
    $events|ConvertTo-Json -Depth 6|Set-Content (Join-Path $dir 'events.json')
    $measurements|ConvertTo-Json|Set-Content (Join-Path $dir 'samples.json')
    $rows|ConvertTo-Json|Set-Content (Join-Path $dir 'summary.json')
    $stderr.GetAwaiter().GetResult()|Set-Content (Join-Path $dir 'stderr.txt')
    Write-Host "Results $dir"
}










