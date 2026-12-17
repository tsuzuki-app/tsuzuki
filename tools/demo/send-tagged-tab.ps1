#Requires -Version 7.0
param(
    [Parameter(Mandatory)]
    [long]$WindowHandle,
    [Parameter(Mandatory)]
    [string]$StateLog
)

$ErrorActionPreference = 'Stop'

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

$expectedWindow = [IntPtr]::new($WindowHandle)
if ([DemoInput]::GetForegroundWindow() -ne $expectedWindow) {
    throw 'The expected test window is no longer in the foreground.'
}
$overlay = [DemoInput]::FindWindow('Tsuzuki.Overlay', $null)
if (![DemoInput]::IsWindowVisible($overlay) -or
    !(Select-String -LiteralPath $StateLog -Pattern 'overlay suggestion ' -Quiet)) {
    throw 'No Tsuzuki suggestion is visible. Confirm the candidate and retry.'
}
if ([DemoInput]::GetForegroundWindow() -ne $expectedWindow) {
    throw 'Focus moved before the tagged Tab could be sent.'
}
if ([DemoInput]::Tap(9, 0x54535442) -ne 2) {
    throw 'SendInput could not send tagged Tab.'
}
