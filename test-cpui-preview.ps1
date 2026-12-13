param(
    [string]$Executable = (Join-Path $PSScriptRoot 'target\x86_64-pc-windows-msvc\debug\switchenv-preview.exe'),
    [switch]$CheckOverflow,
    [switch]$RestackOverflow,
    [ValidateRange(1, 30)][int]$MenuTrials = 1
)

$ErrorActionPreference = 'Stop'
if ($RestackOverflow -and !$CheckOverflow) { throw 'Restacking requires -CheckOverflow.' }
$source = (Resolve-Path -LiteralPath $Executable).Path
$testDirectory = Join-Path $PSScriptRoot ('test-results\cpui-preview\' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $testDirectory | Out-Null
$testExecutable = Join-Path $testDirectory 'switchenv-preview.exe'
Copy-Item -LiteralPath $source -Destination $testExecutable

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

namespace SwitchEnvPreviewTest {
    public static class Native {
        private delegate bool WindowVisitor(IntPtr hwnd, IntPtr data);
        [DllImport("user32.dll")] private static extern bool EnumWindows(WindowVisitor visit, IntPtr data);
        [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr hwnd, StringBuilder text, int count);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int count);
        [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
        [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hwnd);
        [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
        [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
        [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int cx, int cy, uint flags);
        [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
        [DllImport("user32.dll", EntryPoint = "FindWindowW", CharSet = CharSet.Unicode)] private static extern IntPtr FindShellWindow(string windowClass, string title);
        [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] private static extern IntPtr GetWindowLongPtr(IntPtr window, int index);
        [DllImport("user32.dll")] private static extern IntPtr GetAncestor(IntPtr window, uint flags);
        [DllImport("user32.dll")] private static extern IntPtr GetWindow(IntPtr window, uint relationship);
        [DllImport("user32.dll")] private static extern IntPtr WindowFromPoint(Point point);
        [DllImport("user32.dll")] private static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
        [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hwnd, int command);
        [DllImport("user32.dll", EntryPoint = "PostMessageW")] public static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr wparam, IntPtr lparam);
        [StructLayout(LayoutKind.Sequential)] private struct IconId {
            public uint Size;
            public IntPtr Window;
            public uint Id;
            public Guid Guid;
        }
        [StructLayout(LayoutKind.Sequential)] public struct Point {
            public int X, Y;
        }
        [StructLayout(LayoutKind.Sequential)] private struct Rect {
            public int Left, Top, Right, Bottom;
            public override string ToString() { return string.Format("{0},{1},{2},{3}", Left, Top, Right, Bottom); }
        }
        public sealed class MenuPlacement {
            public bool Topmost, OverlapsBackdrop, OwnsOverlap, AtClick;
            public string Coordinates, MenuBounds;
            public IntPtr MenuWindow;
        }
        public static Point LastClick { get; private set; }
        public static bool RestackOpenPanel(IntPtr panel) {
            // Reproduce Explorer refreshing the Z order after the menu is already open.
            // Only reorder an existing topmost flyout. Never change its style or geometry.
            if (panel == IntPtr.Zero || panel != VisibleOverflowPanel() ||
                (GetWindowLongPtr(panel, -20).ToInt64() & 8) == 0) return false;
            return SetWindowPos(panel, new IntPtr(-1), 0, 0, 0, 0, 0x0213);
        }
        public static string DesktopSample(uint processId, IntPtr panel) {
            var foreground = GetForegroundWindow();
            uint foregroundPid;
            GetWindowThreadProcessId(foreground, out foregroundPid);
            var name = new StringBuilder(128);
            GetClassName(foreground, name, name.Capacity);
            Point cursor;
            GetCursorPos(out cursor);
            var menu = MeasureMenuAgainst(processId, panel, "panel");
            return String.Format("panel={0}/{1} fg={2}/{3} cursor={4},{5} {6}", panel,
                IsWindowVisible(panel), name, foregroundPid == processId ? "app" : "other", cursor.X, cursor.Y,
                menu == null ? "no menu" : menu.Coordinates);
        }
        [DllImport("shell32.dll")] private static extern int Shell_NotifyIconGetRect(ref IconId id, out Rect rect);

        public static IntPtr TrayCallbackFor(uint processId) {
            return FindWindow(processId, "SwitchEnvVar.CpuiPreview.Tray", true);
        }

        public static IntPtr MainWindowFor(uint processId) {
            return FindWindow(processId, "SwitchEnvVar \u00b7 CPUI \u9884\u89c8", false);
        }

        public static IntPtr Taskbar() { return FindShellWindow("Shell_TrayWnd", null); }

        public static IntPtr VisibleOverflowPanel() {
            var panel = IntPtr.Zero;
            EnumWindows((window, _) => {
                if (!IsWindowVisible(window)) return true;
                var name = new StringBuilder(256);
                GetClassName(window, name, name.Capacity);
                if (name.ToString() != "TopLevelWindowForOverflowXamlIsland") return true;
                panel = window;
                return false;
            }, IntPtr.Zero);
            return panel;
        }

        private static IntPtr FindWindow(uint processId, string sought, bool byClass) {
            var found = IntPtr.Zero;
            EnumWindows((hwnd, _) => {
                uint owner;
                GetWindowThreadProcessId(hwnd, out owner);
                if (owner != processId) return true;
                var name = new StringBuilder(256);
                if (byClass) GetClassName(hwnd, name, name.Capacity);
                else GetWindowText(hwnd, name, name.Capacity);
                if (name.ToString() != sought) return true;
                found = hwnd;
                return false;
            }, IntPtr.Zero);
            return found;
        }

        public static bool HasTrayIcon(IntPtr hwnd) {
            var id = new IconId { Size = (uint)Marshal.SizeOf(typeof(IconId)), Window = hwnd, Id = 1 };
            Rect rect;
            return hwnd != IntPtr.Zero && Shell_NotifyIconGetRect(ref id, out rect) == 0;
        }

        public static bool OpenTrayMenu(IntPtr hwnd) {
            var id = new IconId { Size = (uint)Marshal.SizeOf(typeof(IconId)), Window = hwnd, Id = 1 };
            Rect rect;
            if (Shell_NotifyIconGetRect(ref id, out rect) != 0) return false;
            var x = (rect.Left + rect.Right) / 2;
            var y = (rect.Top + rect.Bottom) / 2;
            uint position = (uint)((x & 0xffff) | ((y & 0xffff) << 16));
            return SetCursorPos(x, y) && PostMessage(hwnd, 0x8001, new UIntPtr(position), (IntPtr)0x7b);
        }

        public static bool RightClickOverflowIcon(IntPtr hwnd, IntPtr panel) {
            var id = new IconId { Size = (uint)Marshal.SizeOf(typeof(IconId)), Window = hwnd, Id = 1 };
            Rect rect;
            if (panel == IntPtr.Zero || !IsWindowVisible(panel) || Shell_NotifyIconGetRect(ref id, out rect) != 0) return false;
            var point = new Point { X = (rect.Left + rect.Right) / 2, Y = (rect.Top + rect.Bottom) / 2 };
            if (GetAncestor(WindowFromPoint(point), 2) != panel || !SetCursorPos(point.X, point.Y)) return false;
            // During the flyout animation, Explorer can still move the icon after
            // supplying its first screen rectangle. Verify the same target again.
            System.Threading.Thread.Sleep(100);
            Point cursor;
            if (!GetCursorPos(out cursor) || cursor.X != point.X || cursor.Y != point.Y ||
                Shell_NotifyIconGetRect(ref id, out rect) != 0 ||
                (rect.Left + rect.Right) / 2 != point.X || (rect.Top + rect.Bottom) / 2 != point.Y ||
                GetAncestor(WindowFromPoint(point), 2) != panel) return false;
            LastClick = point;
            mouse_event(8, 0, 0, 0, UIntPtr.Zero);
            mouse_event(16, 0, 0, 0, UIntPtr.Zero);
            return true;
        }

        public static MenuPlacement VisibleMenuPlacement(uint processId) {
            return MeasureMenuAgainst(processId, Taskbar(), "taskbar");
        }

        public static MenuPlacement VisibleOverflowMenuPlacement(uint processId, IntPtr panel) {
            if (!IsWindowVisible(panel)) return null;
            return MeasureMenuAgainst(processId, panel, "overflow");
        }

        private static MenuPlacement MeasureMenuAgainst(uint processId, IntPtr backdrop, string label) {
            var window = FindWindow(processId, "#32768", true);
            Rect rect;
            if (window == IntPtr.Zero || !IsWindowVisible(window) || !GetWindowRect(window, out rect)) return null;
            Rect bar;
            if (backdrop == IntPtr.Zero || !GetWindowRect(backdrop, out bar)) return null;
            var left = Math.Max(rect.Left, bar.Left);
            var top = Math.Max(rect.Top, bar.Top);
            var right = Math.Min(rect.Right, bar.Right);
            var bottom = Math.Min(rect.Bottom, bar.Bottom);
            var overlaps = right > left && bottom > top;
            var hit = IntPtr.Zero;
            var ownsOverlap = overlaps;
            var misses = new StringBuilder();
            if (overlaps) {
                foreach (var x in new[]{2,5,8}) foreach (var y in new[]{2,5,8}) {
                    hit = WindowFromPoint(new Point {
                        X = left + (right - left) * x / 10,
                        Y = top + (bottom - top) * y / 10,
                    });
                    if (hit != window && GetAncestor(hit, 2) != window) {
                        ownsOverlap = false;
                        var name = new StringBuilder(128);
                        GetClassName(GetAncestor(hit, 2), name, name.Capacity);
                        misses.AppendFormat(" ({0},{1})={2}", x, y, name);
                    }
                }
            }
            return new MenuPlacement {
                MenuWindow = window,
                AtClick = LastClick.X >= rect.Left && LastClick.X <= rect.Right &&
                    (LastClick.Y == rect.Top || LastClick.Y == rect.Bottom),
                Topmost = (GetWindowLongPtr(window, -20).ToInt64() & 0x8) != 0,
                OverlapsBackdrop = overlaps,
                OwnsOverlap = ownsOverlap,
                MenuBounds = rect.ToString(),
                Coordinates = "menu=" + rect + "; " + label + "=" + bar + "; menu window=" + window
                    + "; menu owner=" + GetWindow(window, 4) + "; overlap hit=" + hit + "; misses=" + misses,
            };
        }
    }
}
'@

$processes = [System.Collections.Generic.List[System.Diagnostics.Process]]::new()

function Start-Preview([switch]$Startup) {
    $launch = @{ FilePath = $testExecutable; PassThru = $true }
    if ($Startup) { $launch.ArgumentList = '--startup' }
    $process = Start-Process @launch
    $processes.Add($process)
    $process
}

function Wait-Until([scriptblock]$Condition, [string]$Failure) {
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds 50
    } while ($timer.ElapsedMilliseconds -lt 6000)
    throw $Failure
}

function Assert-ReopensOriginal {
    $second = Start-Preview
    if (!$second.WaitForExit(6000) -or $second.ExitCode -ne 0) {
        throw 'Second launch did not acknowledge and exit successfully.'
    }
    $handle = [SwitchEnvPreviewTest.Native]::MainWindowFor($primary.Id)
    if (![SwitchEnvPreviewTest.Native]::IsWindowVisible($handle) -or [SwitchEnvPreviewTest.Native]::IsIconic($handle)) {
        throw 'Second launch did not show the original window.'
    }
    $handle
}

function Get-OverflowToggle {
    $bar = [Windows.Automation.AutomationElement]::FromHandle([SwitchEnvPreviewTest.Native]::Taskbar())
    foreach ($button in $bar.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)) {
        if ($button.Current.Name -notin '显示隐藏的图标','Show hidden icons') { continue }
        $invoke = $null
        if ($button.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern,[ref]$invoke)) {
            return $invoke
        }
        Write-Verbose "Skipping non-invokable element $($button.Current.ControlType.ProgrammaticName) $($button.Current.ClassName)"
    }
    throw 'Could not find an invokable Windows 11 hidden-icons button.'
}

function Assert-OverflowMenu([uint32]$ProcessId, [IntPtr]$Callback) {
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,WindowsBase
    $openedPanel = [SwitchEnvPreviewTest.Native]::VisibleOverflowPanel() -eq [IntPtr]::Zero
    $cursor = New-Object SwitchEnvPreviewTest.Native+Point
    $hasCursor = [SwitchEnvPreviewTest.Native]::GetCursorPos([ref]$cursor)
    try {
        if ($openedPanel) { (Get-OverflowToggle).Invoke() }
        Wait-Until { [SwitchEnvPreviewTest.Native]::VisibleOverflowPanel() -ne [IntPtr]::Zero } 'The hidden-icons panel did not appear.'
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            $panel = [SwitchEnvPreviewTest.Native]::VisibleOverflowPanel()
            $clicked = [SwitchEnvPreviewTest.Native]::RightClickOverflowIcon($Callback,$panel)
            if ($clicked) { break }
            Start-Sleep -Milliseconds 60
        } while ($timer.ElapsedMilliseconds -lt 6000)
        if (!$clicked) {
            if ($panel -eq [IntPtr]::Zero) { throw 'The hidden-icons panel closed before the test could click the icon.' }
            throw 'Explorer did not report a stable, clickable SwitchEnvVar icon inside the visible hidden-icons panel.'
        }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            $first = [SwitchEnvPreviewTest.Native]::VisibleMenuPlacement($ProcessId)
            if ($first) { break }
            Start-Sleep -Milliseconds 20
        } while ($timer.ElapsedMilliseconds -lt 1400)
        if (!$first) { throw 'No native menu opened on the first right-click.' }
        $click = [SwitchEnvPreviewTest.Native]::LastClick
        $trace = [Collections.Generic.List[string]]::new()
        $timer = [Diagnostics.Stopwatch]::StartNew()
        foreach ($ms in 0,80,160,300,500) {
            $remaining = $ms - $timer.ElapsedMilliseconds
            if ($remaining -gt 0) { Start-Sleep -Milliseconds $remaining }
            if ($RestackOverflow -and $ms -eq 160) {
                if (![SwitchEnvPreviewTest.Native]::RestackOpenPanel($panel)) {
                    throw 'Could not exercise the late overflow restack on this Explorer instance.'
                }
            }
            $sample = [SwitchEnvPreviewTest.Native]::VisibleOverflowMenuPlacement($ProcessId,$panel)
            if ($VerbosePreference -eq 'Continue' -or !$sample -or !$sample.OwnsOverlap) {
                $trace.Add("$($timer.ElapsedMilliseconds)ms " + [SwitchEnvPreviewTest.Native]::DesktopSample($ProcessId,$panel))
            }
            if (!$sample -or !$sample.AtClick -or $sample.MenuBounds -ne $first.MenuBounds -or $sample.MenuWindow -ne $first.MenuWindow) {
                throw ("The popup moved or the popup/panel closed. click=$($click.X),$($click.Y) first=$($first.MenuBounds) last=$($sample.MenuBounds) " + ($trace -join ' | '))
            }
            if ($ms -ge 80 -and !($RestackOverflow -and $ms -eq 160) -and (!$sample.Topmost -or !$sample.OwnsOverlap)) {
                throw ("The popup did not own all nine overlap points at $ms ms. " + $sample.Coordinates)
            }
        }
        Write-Verbose ($trace -join ' | ')
        Write-Output ('PASS the menu stays in place above the hidden-icons panel. ' + $sample.Coordinates)
    } finally {
        try {
            $null = [SwitchEnvPreviewTest.Native]::PostMessage($Callback,0x1f,[UIntPtr]::Zero,[IntPtr]::Zero)
            Wait-Until { ![SwitchEnvPreviewTest.Native]::VisibleMenuPlacement($ProcessId) } 'The overflow menu did not close.'
            if ($openedPanel -and [SwitchEnvPreviewTest.Native]::VisibleOverflowPanel() -ne [IntPtr]::Zero) {
                (Get-OverflowToggle).Invoke()
                Wait-Until { [SwitchEnvPreviewTest.Native]::VisibleOverflowPanel() -eq [IntPtr]::Zero } 'The hidden-icons panel did not close.'
            }
        } finally {
            if ($hasCursor) { $null = [SwitchEnvPreviewTest.Native]::SetCursorPos($cursor.X,$cursor.Y) }
        }
    }
}

try {
    $primary = Start-Preview -Startup
    Wait-Until { [SwitchEnvPreviewTest.Native]::TrayCallbackFor($primary.Id) -ne [IntPtr]::Zero } 'Hidden launch failed to create the tray callback window.'
    $callback = [SwitchEnvPreviewTest.Native]::TrayCallbackFor($primary.Id)
    Wait-Until { [SwitchEnvPreviewTest.Native]::HasTrayIcon($callback) } 'Explorer did not register the preview tray icon.'
    $duplicate = Start-Preview -Startup
    if (!$duplicate.WaitForExit(6000) -or $duplicate.ExitCode -ne 0) { throw 'Repeated hidden launch did not exit successfully.' }
    $primary.Refresh()
    if ($primary.HasExited) { throw "Hidden launch exited unexpectedly with code $($primary.ExitCode)." }
    if ([SwitchEnvPreviewTest.Native]::IsWindowVisible([SwitchEnvPreviewTest.Native]::MainWindowFor($primary.Id))) {
        throw 'Hidden launch presented the preview window.'
    }

    if ($CheckOverflow) {
        foreach ($trial in 1..$MenuTrials) {
            Write-Output "Tray menu $trial of $MenuTrials"
            Assert-OverflowMenu $primary.Id $callback
            if ($trial -lt $MenuTrials) { Start-Sleep -Milliseconds 400 }
        }
    } else {
        $cursor = New-Object SwitchEnvPreviewTest.Native+Point
        $hasCursor = [SwitchEnvPreviewTest.Native]::GetCursorPos([ref]$cursor)
        try {
            if (![SwitchEnvPreviewTest.Native]::OpenTrayMenu($callback)) { throw 'Could not open the tray context menu at the icon.' }
            Wait-Until { [SwitchEnvPreviewTest.Native]::VisibleMenuPlacement($primary.Id) } 'The tray context menu did not appear.'
            $placement = [SwitchEnvPreviewTest.Native]::VisibleMenuPlacement($primary.Id)
            if (!$placement.OverlapsBackdrop -or !$placement.Topmost -or !$placement.OwnsOverlap) {
                throw ('Expected the menu at its original overlapping position, above the taskbar. ' + $placement.Coordinates +
                    ('; topmost={0}; overlaps={1}; hit test reached menu={2}' -f $placement.Topmost, $placement.OverlapsBackdrop, $placement.OwnsOverlap))
            }
            Write-Output ('PASS the menu owns the overlapping region. ' + $placement.Coordinates)
        } finally {
            $null = [SwitchEnvPreviewTest.Native]::PostMessage($callback, 0x1f, [UIntPtr]::Zero, [IntPtr]::Zero)
            if ($hasCursor) { $null = [SwitchEnvPreviewTest.Native]::SetCursorPos($cursor.X, $cursor.Y) }
        }
        Wait-Until { ![SwitchEnvPreviewTest.Native]::VisibleMenuPlacement($primary.Id) } 'The tray context menu did not close.'
    }

    $handle = Assert-ReopensOriginal
    if (![SwitchEnvPreviewTest.Native]::PostMessage($handle, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)) { throw 'Could not request window close.' }
    Wait-Until { ![SwitchEnvPreviewTest.Native]::IsWindowVisible($handle) } 'Close did not hide the original window.'
    $handle = Assert-ReopensOriginal
    if (![SwitchEnvPreviewTest.Native]::ShowWindowAsync($handle, 6)) { throw 'Could not request minimization.' }
    Wait-Until { ![SwitchEnvPreviewTest.Native]::IsWindowVisible($handle) } 'Minimizing did not hide the original window.'

    # A one-click notification does not open the window. The double-click notification
    # must restore the same window registered with Explorer above.
    if (![SwitchEnvPreviewTest.Native]::PostMessage($callback, 0x8001, [UIntPtr]::Zero, [IntPtr]0x400)) {
        throw 'Could not send the single tray selection notification.'
    }
    Start-Sleep -Milliseconds 220
    if ([SwitchEnvPreviewTest.Native]::IsWindowVisible($handle)) { throw 'A single tray selection unexpectedly opened the window.' }
    if (![SwitchEnvPreviewTest.Native]::PostMessage($callback, 0x8001, [UIntPtr]::Zero, [IntPtr]0x203)) {
        throw 'Could not send the tray double-click notification.'
    }
    Wait-Until { [SwitchEnvPreviewTest.Native]::IsWindowVisible($handle) -and ![SwitchEnvPreviewTest.Native]::IsIconic($handle) } 'Double-clicking the tray did not restore the original window.'
} finally {
    foreach ($process in $processes) {
        if (!$process.HasExited) {
            $process.Kill()
            $process.WaitForExit()
        }
        $process.Dispose()
    }
    Wait-Until {
        try { Remove-Item -LiteralPath $testExecutable -Force -ErrorAction Stop; return $true }
        catch { return !(Test-Path -LiteralPath $testExecutable) }
    } 'The temporary preview executable was not released after exit.'
    $demoDirectory = Join-Path $testDirectory 'demo-data'
    if (Test-Path -LiteralPath $demoDirectory) {
        foreach ($name in @('state.json','mock-environment.json','.switchenv.lock')) {
            Remove-Item -LiteralPath (Join-Path $demoDirectory $name) -ErrorAction SilentlyContinue
        }
        if (!(Get-ChildItem -LiteralPath $demoDirectory -Force)) { Remove-Item -LiteralPath $demoDirectory }
    }
    if (!(Get-ChildItem -LiteralPath $testDirectory -Force)) { Remove-Item -LiteralPath $testDirectory }
}

'PASS Explorer tray registration, hidden launch, repeated hidden launch, manual relaunch, close-to-tray, minimize-to-tray, double-click tray activation, and tray menu z-order.'
