#Requires -Version 7.0
param(
    [string]$CirroLauncher,
    [string]$RecordingPath,
    [switch]$Narrow
)

$ErrorActionPreference = 'Stop'
if ([bool]$CirroLauncher -ne [bool]$RecordingPath) {
    throw 'Provide both -CirroLauncher and -RecordingPath to record the demo.'
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$work = Join-Path $repo ('target/tagged-tab-demo/runs/' + [Guid]::NewGuid().ToString('N'))
$build = Join-Path $repo 'target/tagged-tab-demo'
New-Item -ItemType Directory -Path $work -Force | Out-Null
Write-Host "Test files: $work"
if ($CirroLauncher) {
    $CirroLauncher = (Resolve-Path -LiteralPath $CirroLauncher).Path
    $RecordingPath = [IO.Path]::GetFullPath($RecordingPath)
    if (([IO.Path]::GetExtension($RecordingPath)) -ne '.webm' -or
        (Test-Path -LiteralPath $RecordingPath) -or
        (Test-Path -LiteralPath ([IO.Path]::ChangeExtension($RecordingPath, '.json')))) {
        throw 'Choose a fresh .webm path with no existing WebM or JSON file.'
    }
}

Push-Location $repo
try {
    cargo build --release --target-dir $build -p tsuzuki-windows -p mock-api --features tsuzuki-windows/demo-tab-input
    if ($LASTEXITCODE -ne 0) { throw 'The demo build failed.' }
} finally {
    Pop-Location
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class DemoInput {
    [StructLayout(LayoutKind.Sequential)]
    struct Keyboard { public ushort Vk, Scan; public uint Flags, Time; public UIntPtr Tag; }
    [StructLayout(LayoutKind.Sequential)]
    struct Mouse { public int X,Y; public uint Data, Flags, Time; public UIntPtr Tag; }
    [StructLayout(LayoutKind.Explicit)]
    struct Payload { [FieldOffset(0)] public Keyboard Key; [FieldOffset(0)] public Mouse Mouse; }
    [StructLayout(LayoutKind.Sequential)]
    struct Input { public uint Type; public Payload Data; }
    [DllImport("user32.dll", SetLastError=true)] static extern uint SendInput(uint count, Input[] inputs, int size);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string name, string title);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr handle);
    public static uint Tap(ushort key, uint tag) {
        Input down = new Input { Type = 1 };
        down.Data.Key.Vk = key;
        down.Data.Key.Tag = new UIntPtr(tag);
        Input up = down;
        up.Data.Key.Flags = 2;
        return SendInput(2, new[] { down, up }, Marshal.SizeOf<Input>());
    }
}
'@

$mock = $null
$app = $null
$form = $null
$timer = $null
$state = @{}
try {
    $mockUrl = Join-Path $work 'mock-url.txt'
    $mock = Start-Process (Join-Path $build 'release/mock-api.exe') `
        -ArgumentList '--reply " we can meet in the afternoon." --delay-ms 450' `
        -WindowStyle Hidden -PassThru -RedirectStandardOutput $mockUrl
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $url = Get-Content -LiteralPath $mockUrl -TotalCount 1
    } until ($url -or $mock.HasExited -or $deadline.Elapsed.TotalSeconds -ge 5)
    if ($url -notmatch '^http://127\.0\.0\.1:\d+/v1$') { throw 'The mock API did not start.' }

    @"
provider = "openai"
welcomed = true
[openai]
base_url = "$url"
model = "demo"
"@ | Set-Content -LiteralPath (Join-Path $work 'config.toml')
    $appLog = Join-Path $work 'tsuzuki.log'
    $app = Start-Process (Join-Path $build 'release/tsuzuki.exe') `
        -ArgumentList "--config-dir `"$work`" --data-dir `"$work`" --log-to-console --trace-native" `
        -WindowStyle Hidden -PassThru -RedirectStandardOutput $appLog
    Start-Sleep -Milliseconds 600
    if ($app.HasExited) {
        Get-Content -LiteralPath $appLog
        throw 'The test instance exited. Quit regular Tsuzuki from its tray menu before retrying.'
    }

    $form = [Windows.Forms.Form]::new()
    $form.Text = 'Tsuzuki sample editor'
    $form.FormBorderStyle = 'None'
    $form.WindowState = 'Maximized'
    $form.BackColor = [Drawing.Color]::FromArgb(244, 246, 250)
    $form.TopMost = $true

    $title = [Windows.Forms.Label]::new()
    $title.Text = 'Draft'
    $title.Font = [Drawing.Font]::new('Segoe UI', 24)
    $title.AutoSize = $true
    $title.Location = [Drawing.Point]::new(150, 126)
    $form.Controls.Add($title)

    $box = [Windows.Forms.TextBox]::new()
    $box.Multiline = $true
    $box.AcceptsTab = $true
    $box.Font = [Drawing.Font]::new('Segoe UI', 24)
    $box.Location = [Drawing.Point]::new(150, 200)
    $prefix = 'about tomorrow,'
    $expected = $prefix + ' we can meet in the afternoon.'
    $width = if ($Narrow) {
        [Windows.Forms.TextRenderer]::MeasureText($prefix + ' we can', $box.Font).Width
    } else { 1320 }
    $box.Size = [Drawing.Size]::new($width, 310)
    $box.AccessibleName = 'Draft'
    $form.Controls.Add($box)
    $form.ActiveControl = $box
    $form.Add_Shown({ $form.Activate(); $box.Focus() | Out-Null })

    $clock = [Diagnostics.Stopwatch]::StartNew()
    $state = @{ Index = 0; SentTab = $false; Capture = $null; Failure = $null; FinalText = '' }
    $timer = [Windows.Forms.Timer]::new()
    $timer.Interval = 135
    $timer.Add_Tick({
        try {
            $elapsed = $clock.ElapsedMilliseconds
            $foreground = [DemoInput]::GetForegroundWindow() -eq $form.Handle
            if (!$foreground -and $state.Index -eq 0 -and $elapsed -lt 5000) {
                $form.Activate()
            }
            if ($foreground -and !$box.Focused -and $state.Index -eq 0) {
                $box.Focus() | Out-Null
            }
            $hasFocus = $foreground -and $box.Focused
            if (!$hasFocus -and $elapsed -ge 5000) {
                throw 'The test text box does not have keyboard focus. Run this script in the interactive desktop with the sample editor foregrounded.'
            }
            if ($hasFocus -and $CirroLauncher -and !$state.Capture -and $elapsed -ge 800) {
                $arguments = '/d /c ""{0}" record --screen 0 --duration-ms 11100 -o "{1}" --json"' -f $CirroLauncher, $RecordingPath
                $state.Capture = Start-Process cmd.exe -ArgumentList $arguments -WindowStyle Hidden -PassThru
            }
            if ($hasFocus -and $elapsed -ge 2200 -and $state.Index -lt $prefix.Length) {
                $key = switch ($prefix[$state.Index]) {
                    ' ' { 32 }
                    ',' { 188 }
                    default { [int][char]::ToUpperInvariant($prefix[$state.Index]) }
                }
                if ([DemoInput]::Tap($key, 0) -ne 2) { throw 'SendInput could not type into the test editor.' }
                $state.Index++
            }
            if ($hasFocus -and $elapsed -ge 6800 -and !$state.SentTab -and $box.Text -ceq $prefix) {
                $overlay = [DemoInput]::FindWindow('Tsuzuki.Overlay', $null)
                if ([DemoInput]::IsWindowVisible($overlay) -and
                    (Select-String -LiteralPath $appLog -Pattern 'overlay suggestion' -Quiet)) {
                    if ([DemoInput]::Tap(9, 0x54535442) -ne 2) { throw 'SendInput could not send tagged Tab.' }
                    $state.SentTab = $true
                }
            }
            $captureFinished = !$state.Capture -or $state.Capture.HasExited
            if (($elapsed -ge 12700 -and $captureFinished) -or $elapsed -ge 20000) {
                $state.FinalText = $box.Text
                $form.Close()
            }
        } catch {
            $state.Failure = $_
            $form.Close()
        }
    })

    $timer.Start()
    [Windows.Forms.Application]::Run($form)
    if ($state.Failure) { throw $state.Failure }
    if (!$state.SentTab -or $state.FinalText -cne $expected) {
        throw "Expected '$expected' after tagged Tab, got '$($state.FinalText)' (sent $($state.Index) characters, Tab sent: $($state.SentTab)). Read '$appLog' for details."
    }
    if ($Narrow -and !(Select-String -LiteralPath $appLog -Pattern 'overlay suggestion .*clipped=true' -Quiet)) {
        throw 'Tab inserted the expected text, but the narrow editor did not clip the suggestion.'
    }
    if ($CirroLauncher) {
        $metadataPath = [IO.Path]::ChangeExtension($RecordingPath, '.json')
        if (!$state.Capture -or !$state.Capture.HasExited -or
            !(Test-Path -LiteralPath $metadataPath) -or !(Test-Path -LiteralPath $RecordingPath)) {
            throw 'The Tab test passed, but Cirro did not finalize the recording.'
        }
    }
    Write-Output "PASS: $($state.FinalText)"
} finally {
    if ($timer) { $timer.Dispose() }
    if ($form) { $form.Dispose() }
    foreach ($process in @($state.Capture, $app, $mock)) {
        if ($process -and !$process.HasExited) { Stop-Process -Id $process.Id -ErrorAction SilentlyContinue }
    }
}
