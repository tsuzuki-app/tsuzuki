#Requires -Version 7.4
[CmdletBinding()]
param([Parameter(Mandatory, Position=0)][ValidateSet('start','status','stop')][string]$Action)

$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$root = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TsuzukiGuiTest'
$stateFile = Join-Path $root 'active.json'
$answer = ' the purple notebook arrives on Thursday.'

function Read-State {
    if (Test-Path -LiteralPath $stateFile) { Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json }
}
function Write-State($record) {
    $temporary = "$stateFile.new"
    $record | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $temporary -Encoding utf8
    Move-Item -LiteralPath $temporary -Destination $stateFile -Force
}
function Identify($process, $path) {
    @{ Id = $process.Id; Path = $path; Started = [string]$process.StartTime.ToUniversalTime().Ticks }
}
function Get-Owned($record) {
    if (!$record) { return }
    $p = Get-Process -Id $record.Id -ErrorAction SilentlyContinue
    if ($p -and $p.Path -eq $record.Path -and [string]$p.StartTime.ToUniversalTime().Ticks -eq $record.Started) { $p }
}
function Stop-Owned($record) {
    $p = Get-Owned $record
    if ($p) { $p.Kill(); if (!$p.WaitForExit(6000)) { throw "Timed out stopping PID $($p.Id)." } }
}
function Test-Mock($record) {
    if (!$record.Url -or $record.Url -notmatch '^http://127\.0\.0\.1:(\d{1,5})/v1$') { return $false }
    $port = [int]$Matches[1]
    $p = Get-Owned $record.Mock
    if (!$p) { return $false }
    try {
        $owner = @(Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort $port -State Listen -ErrorAction Stop)
        if ($owner.Count -ne 1 -or $owner[0].OwningProcess -ne $p.Id) { return $false }
        $r = Invoke-RestMethod -Method Post -Uri "$($record.Url)/chat/completions" -ContentType 'application/json' -Body '{}' -TimeoutSec 3 -NoProxy
        return $r.choices[0].message.content -ceq $answer
    } catch { return $false }
}
function Assert-NoTsuzuki {
    if (Get-Process -Name tsuzuki -ErrorAction SilentlyContinue) {
        throw 'Tsuzuki is already running. Quit it yourself before testing. The launcher did not stop or change it.'
    }
}
function Get-BuildChanges {
    git -C $repo status --porcelain -- . ':(exclude)tools/demo/gui-test.ps1' ':(exclude)tools/demo/gui-test.sh' ':(exclude)docs/gui-testing.md' ':(exclude)docs/gui-testing.ja.md'
    if ($LASTEXITCODE -ne 0) { throw 'Could not inspect the checkout.' }
}
function Get-CachedBuild {
    if (!(Test-Path -LiteralPath (Join-Path $repo 'Cargo.toml')) -or !(Test-Path -LiteralPath (Join-Path $repo 'tools/mock-api/Cargo.toml'))) {
        throw 'Run this script from tools/demo in the Tsuzuki repository.'
    }
    $commit = git -C $repo rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $commit -notmatch '^[a-f0-9]{40}$') { throw 'Could not identify the official checkout commit.' }
    if (Get-BuildChanges) { throw 'Build sources must match HEAD so the cache matches the commit.' }
    $cache = Join-Path $root "cache\$commit"
    $a = Join-Path $cache 'tsuzuki.exe'
    $m = Join-Path $cache 'mock-api.exe'
    $manifest = Join-Path $cache 'manifest.json'
    if ((Test-Path -LiteralPath $a) -and (Test-Path -LiteralPath $m) -and (Test-Path -LiteralPath $manifest)) {
        $proof = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
        if ($proof.Commit -eq $commit -and (Get-FileHash -LiteralPath $a).Hash -eq $proof.App -and (Get-FileHash -LiteralPath $m).Hash -eq $proof.Mock) {
            Write-Host "Reuse tagged build: $commit"
            return @{ Commit=$commit; App=$a; Mock=$m }
        }
        throw "Cache failed verification. Inspect or remove only this entry before retrying: $cache"
    }

    Write-Host "Build tagged binaries: $commit"
    $target = Join-Path $root 'build'
    Push-Location -LiteralPath $repo
    try {
        cargo build --locked --release --target-dir $target -p tsuzuki-windows -p mock-api --features tsuzuki-windows/demo-tab-input | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'Tagged build failed.' }
        if ((git rev-parse HEAD) -ne $commit -or (Get-BuildChanges)) { throw 'Checkout changed while building.' }
    } finally { Pop-Location }
    $binaries = Join-Path $target 'release'
    New-Item -ItemType Directory -Path $cache -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $binaries 'tsuzuki.exe') -Destination $a
    Copy-Item -LiteralPath (Join-Path $binaries 'mock-api.exe') -Destination $m
    @{ Commit=$commit; App=(Get-FileHash -LiteralPath $a).Hash; Mock=(Get-FileHash -LiteralPath $m).Hash } |
        ConvertTo-Json | Set-Content -LiteralPath $manifest -Encoding utf8
    @{ Commit=$commit; App=$a; Mock=$m }
}

$mutex = [Threading.Mutex]::new($false,'Local\TsuzukiGuiTestSurface')
$locked = $false
try {
    try { $locked = $mutex.WaitOne([TimeSpan]::FromSeconds(5)) }
    catch [Threading.AbandonedMutexException] { $locked = $true }
    if (!$locked) { throw 'Another launcher command is in progress.' }
    $s = Read-State
    switch ($Action) {
        'status' {
            if (!$s) { Write-Host 'Stopped (no launcher-owned session).'; return }
            $appOK = [bool](Get-Owned $s.App)
            $mockOK = Test-Mock $s
            if ($appOK -and $mockOK) { Write-Host 'Running (isolated; mock response verified).' }
            else { Write-Host "Incomplete session: app=$appOK loopback mock=$mockOK. Run stop before trying again." }
            Write-Host "Commit: $($s.Commit)"
            Write-Host "State log: $($s.Log)"
        }
        'stop' {
            if (!$s) { Write-Host 'Stopped (no launcher-owned session).'; return }
            Stop-Owned $s.App
            Stop-Owned $s.Mock
            Remove-Item -LiteralPath $stateFile
            Write-Host "Stopped launcher-owned processes. State log kept: $($s.Log)"
        }
        'start' {
            New-Item -ItemType Directory -Path $root -Force | Out-Null
            if ($s) { throw 'A launcher session is recorded. Run status or stop first.' }
            Assert-NoTsuzuki
            $build = Get-CachedBuild
            Assert-NoTsuzuki
            $run = Join-Path $root ("runs\"+[Guid]::NewGuid().ToString('N'))
            New-Item -ItemType Directory -Path $run -Force | Out-Null
            $s = @{ Commit=$build.Commit; Mock=$null; App=$null; Url=$null; Log=(Join-Path $run 'state.log') }
            $stdout = Join-Path $run 'mock-url.txt'
            Write-State $s
            try {
                $mockProcess = Start-Process -FilePath $build.Mock -ArgumentList '--reply " the purple notebook arrives on Thursday." --delay-ms 450' -WindowStyle Hidden -RedirectStandardOutput $stdout -PassThru
                $s.Mock = Identify $mockProcess $build.Mock
                Write-State $s
                for ($i=0; $i -lt 40 -and !$s.Url; $i++) {
                    if ($mockProcess.HasExited) { throw 'Loopback mock exited.' }
                    Start-Sleep -Milliseconds 125
                    $s.Url = Get-Content -LiteralPath $stdout -TotalCount 1 -ErrorAction SilentlyContinue
                }
                if (!(Test-Mock $s)) { throw 'Could not verify the loopback mock endpoint and owner.' }
                @"
provider = "openai"
welcomed = true
[openai]
base_url = "$($s.Url)"
model = "demo"
"@ | Set-Content -LiteralPath (Join-Path $run 'config.toml') -Encoding utf8
                Assert-NoTsuzuki
                $appArgs = '--config-dir "{0}" --data-dir "{0}" --log-to-console --trace-native' -f $run
                $overrides = @{ HTTP_PROXY=''; HTTPS_PROXY=''; ALL_PROXY=''; NO_PROXY='127.0.0.1,localhost' }
                $appProcess = Start-Process -FilePath $build.App -ArgumentList $appArgs -WindowStyle Hidden -RedirectStandardOutput $s.Log -Environment $overrides -PassThru
                $s.App = Identify $appProcess $build.App
                Write-State $s
                Start-Sleep -Milliseconds 850
                if ($appProcess.HasExited) { throw "Test app exited. See $($s.Log)." }
                Write-Host "Started isolated tagged build $($s.Commit)"
                Write-Host "State log: $($s.Log)"
            } catch {
                Stop-Owned $s.App
                Stop-Owned $s.Mock
                Remove-Item -LiteralPath $stateFile -ErrorAction SilentlyContinue
                throw
            }
        }
    }
} finally {
    if ($locked) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
}
