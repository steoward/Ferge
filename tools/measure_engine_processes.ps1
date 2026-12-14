# Sample already-running processes without changing focus, input or game state.
# Example (PowerShell 7): ./tools/measure_engine_processes.ps1 -IncludeFerge
# Supply the workload and graphics settings separately when publishing results.
#
# Non-intrusive by construction — this script only reads OS counters:
#  - Workload data comes from Get-Process / Process.Refresh(): CPU times,
#    working set, private bytes and thread count. No focus change, no
#    SetForegroundWindow, no ShowWindow, no keybd_event, no input of any kind.
#  - It never attaches to, debugs, suspends or reads the address space of the
#    target process, and it never modifies or deletes its files.
#  - The only file access is static: VersionInfo of the image plus
#    `rea inspect-pe-resources <image>` (a PE parser run against the file on
#    disk), so `rea` must be on PATH.
#  - Nothing is written to disk; the JSON report goes to stdout.
#  - It requires exactly one running instance of each sampled process name and
#    aborts instead of guessing when a name is missing or ambiguous.
# The interactive counterpart (tools/gta_live_probe.ps1) is the only tool in
# tools/ that can take focus or inject input, and it refuses those actions
# unless -AllowInteractive is passed explicitly.
[CmdletBinding()]
param(
    [ValidateRange(2, 601)][int]$Samples = 11,
    [ValidateRange(100, 10000)][int]$IntervalMs = 1000,
    [switch]$IncludeFerge
)

$ErrorActionPreference = 'Stop'
$names = @('GTA5')
if ($IncludeFerge) { $names += 'ferge-prologue' }
$targets = foreach ($name in $names) {
    $found = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
    if ($found.Count -ne 1) {
        throw "Expected one running $name process, found $($found.Count)."
    }
    $found[0]
}
$targets = @($targets)
$game = $targets[0]
$version = (Get-Item -LiteralPath $game.Path).VersionInfo.FileVersion
$raw = & rea inspect-pe-resources $game.Path --format json --full-output
if ($LASTEXITCODE -ne 0) { throw 'REA could not inspect the running GTA V image.' }
$report = $raw | ConvertFrom-Json
$coverage = $report.data.normalized_result.coverage
if (-not $report.ok -or $coverage.status -ne 'complete' -or
    -not $report.data.evidence_id -or -not $report.data.subject.digest.sha256) {
    throw 'Incomplete REA resource inventory.'
}

$clock = [Diagnostics.Stopwatch]::StartNew()
$rows = for ($i = 0; $i -lt $Samples; $i++) {
    if ($i -gt 0) { Start-Sleep -Milliseconds $IntervalMs }
    foreach ($target in $targets) {
        $target.Refresh()
        if ($target.HasExited) { throw "Process $($target.Id) exited during sampling." }
        [pscustomobject]@{
            process = $target.ProcessName
            elapsed_ms = $clock.ElapsedMilliseconds
            cpu_ms = $target.TotalProcessorTime.TotalMilliseconds
            working_set_bytes = $target.WorkingSet64
            private_bytes = $target.PrivateMemorySize64
            threads = $target.Threads.Count
        }
    }
}

[pscustomobject]@{
    gta_version = $version
    sha256 = $report.data.subject.digest.sha256
    evidence_id = $report.data.evidence_id
    pe_entries = $coverage.examined_entries
    pe_resources = $coverage.resources
    samples = $rows
} | ConvertTo-Json -Depth 4
