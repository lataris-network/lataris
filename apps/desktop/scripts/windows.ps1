# The top-level windows of one process, for smoke.mjs: what a user closes when they click the app's close button.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File windows.ps1 -ProcessId <pid> [-Close <title>]
#
# Prints one line per window (handle, class, visible or hidden, title). With -Close, the visible window
# titled exactly <title> then gets WM_CLOSE, as the close button's click sends it (taskkill sends it to every
# window of the process, the hidden ones the app's libraries keep for their own use included).
param(
  [Parameter(Mandatory = $true)][uint32]$ProcessId,
  [string]$Close = ""
)

Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class AppWindows {
  delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr lparam);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int max);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder text, int max);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);

  public class Win {
    public IntPtr Handle;
    public string Class;
    public string Title;
    public bool Visible;
  }

  public static List<Win> Of(uint pid) {
    List<Win> found = new List<Win>();
    EnumWindows(delegate (IntPtr hwnd, IntPtr lparam) {
      uint owner;
      GetWindowThreadProcessId(hwnd, out owner);
      if (owner == pid) {
        StringBuilder title = new StringBuilder(256);
        StringBuilder cls = new StringBuilder(256);
        GetWindowText(hwnd, title, title.Capacity);
        GetClassName(hwnd, cls, cls.Capacity);
        Win w = new Win();
        w.Handle = hwnd;
        w.Class = cls.ToString();
        w.Title = title.ToString();
        w.Visible = IsWindowVisible(hwnd);
        found.Add(w);
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
"@

$windows = [AppWindows]::Of($ProcessId)
foreach ($w in $windows) {
  $state = if ($w.Visible) { "visible" } else { "hidden" }
  Write-Output ("window 0x{0:X} {1} {2} '{3}'" -f $w.Handle.ToInt64(), $w.Class, $state, $w.Title)
}
if ($Close -ne "") {
  $main = $windows | Where-Object { $_.Visible -and $_.Title -ceq $Close } | Select-Object -First 1
  if ($null -eq $main) {
    Write-Output ("no visible window titled '{0}'" -f $Close)
    exit 3
  }
  if (-not [AppWindows]::PostMessage($main.Handle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)) {
    Write-Output "PostMessage failed"
    exit 4
  }
  Write-Output ("WM_CLOSE posted to 0x{0:X}" -f $main.Handle.ToInt64())
}
