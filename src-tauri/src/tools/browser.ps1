$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

Add-Type @"
using System;
using System.Runtime.InteropServices;
public class IslandBrowserWindows {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}
public class IslandBrowserMouse {
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, int dwExtraInfo);
    public const uint LEFTDOWN = 0x0002;
    public const uint LEFTUP = 0x0004;
    public static void Click(int x, int y) {
        SetCursorPos(x, y);
        mouse_event(LEFTDOWN, 0, 0, 0, 0);
        mouse_event(LEFTUP, 0, 0, 0, 0);
    }
}
"@

$browserProcesses = @('chrome', 'brave', 'msedge', 'firefox', 'vivaldi', 'opera', 'thorium')
$root = [System.Windows.Automation.AutomationElement]::RootElement

function Get-BrowserWindow {
    $children = $root.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)
    $browserWindows = @()
    foreach ($child in $children) {
        try {
            $proc = Get-Process -Id $child.Current.ProcessId -ErrorAction SilentlyContinue
            if ($null -ne $proc -and $browserProcesses -contains $proc.ProcessName.ToLowerInvariant()) {
                $browserWindows += $child
            }
        } catch { }
    }
    if ($browserWindows.Count -eq 0) { return $null }
    try {
        $foreground = [IslandBrowserWindows]::GetForegroundWindow().ToInt64()
        if ($foreground -ne 0) {
            foreach ($child in $browserWindows) {
                if ([int64]$child.Current.NativeWindowHandle -eq $foreground) { return $child }
            }
        }
    } catch { }
    return $browserWindows[0]
}

function Get-DocumentText($window) {
    $cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Document)
    $doc = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
    if ($null -eq $doc) { return '' }
    try {
        $pattern = $doc.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
        return $pattern.DocumentRange.GetText(30000)
    } catch { return '' }
}

function Get-Address($window) {
    try {
        $cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)
        $edits = $window.FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond)
        foreach ($edit in $edits) {
            try {
                $pattern = $edit.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
                $value = $pattern.Current.Value
                if (-not [string]::IsNullOrWhiteSpace($value)) { return $value }
            } catch { }
        }
    } catch { }
    return ''
}

function Get-ClickableElements($window) {
    $types = @(
        [System.Windows.Automation.ControlType]::Hyperlink,
        [System.Windows.Automation.ControlType]::Button,
        [System.Windows.Automation.ControlType]::Text
    )
    $conditions = @()
    foreach ($type in $types) {
        $conditions += New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, $type)
    }
    $or = New-Object System.Windows.Automation.OrCondition($conditions)
    return $window.FindAll([System.Windows.Automation.TreeScope]::Descendants, $or)
}

function Invoke-Element($element) {
    try {
        $pattern = $element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
        if ($null -ne $pattern) { $pattern.Invoke(); return $true }
    } catch { }
    try {
        $pattern = $element.GetCurrentPattern([System.Windows.Automation.LegacyIAccessiblePattern]::Pattern)
        if ($null -ne $pattern) { $pattern.DoDefaultAction(); return $true }
    } catch { }
    try {
        $rect = $element.Current.BoundingRectangle
        if ($rect.Width -gt 0 -and $rect.Height -gt 0) {
            [IslandBrowserMouse]::Click([int]($rect.Left + $rect.Width / 2), [int]($rect.Top + $rect.Height / 2))
            return $true
        }
    } catch { }
    return $false
}

$action = $env:ISLAND_BROWSER_ACTION
$target = $env:ISLAND_BROWSER_TARGET
$indexText = $env:ISLAND_BROWSER_INDEX

$window = Get-BrowserWindow
if ($null -eq $window) {
    @{ found = $false; error = 'no browser window is open' } | ConvertTo-Json -Compress
    exit 0
}

if ($action -eq 'read') {
    $text = Get-DocumentText $window
    $url = Get-Address $window
    @{ found = $true; title = $window.Current.Name; url = $url; text = $text } | ConvertTo-Json -Compress -Depth 3
    exit 0
}

if ($action -eq 'click') {
    $elements = @(Get-ClickableElements $window | Where-Object {
        try { -not $_.Current.IsOffscreen -and -not [string]::IsNullOrWhiteSpace($_.Current.Name) } catch { $false }
    })
    if ($elements.Count -eq 0) {
        @{ found = $false; error = 'the page has no clickable links or buttons' } | ConvertTo-Json -Compress
        exit 0
    }

    $chosen = $null
    if (-not [string]::IsNullOrWhiteSpace($indexText)) {
        $index = 0
        if (-not [int]::TryParse($indexText, [ref]$index)) { $index = 1 }
        $ordered = @($elements | Sort-Object { $_.Current.BoundingRectangle.Top }, { $_.Current.BoundingRectangle.Left })
        if ($index -ge 1 -and $index -le $ordered.Count) { $chosen = $ordered[$index - 1] }
    } else {
        $needle = $target.ToLowerInvariant().Trim()
        $bestRank = 99
        foreach ($element in $elements) {
            $name = $element.Current.Name.ToLowerInvariant().Trim()
            $rank = 99
            if ($name -eq $needle) { $rank = 0 }
            elseif ($name.StartsWith($needle)) { $rank = 1 }
            elseif ($name.Contains($needle)) { $rank = 2 }
            elseif ($needle.Contains($name) -and $name.Length -ge 3) { $rank = 3 }
            if ($rank -lt $bestRank) { $bestRank = $rank; $chosen = $element }
        }
        if ($bestRank -eq 99) { $chosen = $null }
    }

    if ($null -eq $chosen) {
        @{ found = $false; error = 'no matching link or button was found on the page' } | ConvertTo-Json -Compress
        exit 0
    }

    $name = $chosen.Current.Name
    if (Invoke-Element $chosen) {
        Start-Sleep -Milliseconds 400
        @{ found = $true; name = $name; title = (Get-BrowserWindow).Current.Name } | ConvertTo-Json -Compress
    } else {
        @{ found = $false; error = 'the link could not be clicked' } | ConvertTo-Json -Compress
    }
    exit 0
}

@{ found = $false; error = 'unknown browser action' } | ConvertTo-Json -Compress
