# Deletes a timer from the Windows Clock app (Alarms & Clock).
# Invoked by Island with ISLAND_CLOCK_LABEL set to the timer's name.
#
# Clock hides the delete button: it only appears in "Edit timer" mode. The
# script opens the timer page, enters edit mode, picks the newest card with
# the matching name and presses Delete.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes

    $label = $env:ISLAND_CLOCK_LABEL
    if ([string]::IsNullOrWhiteSpace($label)) { throw 'no timer name was given' }

    function Find-ById($parent, $id) {
        $cond = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
        return $parent.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
    }

    function Find-ClockWindow {
        $root = [System.Windows.Automation.AutomationElement]::RootElement
        $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children,
            [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($w in $windows) {
            if ($w.Current.ControlType.ProgrammaticName -ne 'ControlType.Window') { continue }
            if (Find-ById $w 'EditTimersButton') { return $w }
            # Clock remembers edit mode between visits, so the edit button may
            # already be replaced by Done. These ids identify the timer page.
            if (Find-ById $w 'DoneButton') { return $w }
            if (Find-ById $w 'TimerViewGrid') { return $w }
            if (Find-ById $w 'TimerButton') { return $w }
        }
        return $null
    }

    Start-Process 'ms-clock:timer' | Out-Null

    $win = $null
    for ($i = 0; $i -lt 50; $i++) {
        Start-Sleep -Milliseconds 150
        $win = Find-ClockWindow
        if ($win) { break }
    }
    if (-not $win) { throw 'the Clock window did not open' }

    try { $win.SetFocus() } catch { }
    Start-Sleep -Milliseconds 300

    $timerTab = Find-ById $win 'TimerButton'
    if ($timerTab) {
        try {
            $selection = $timerTab.GetCurrentPattern(
                [System.Windows.Automation.SelectionItemPattern]::Pattern)
            if ($selection) { $selection.Select() }
        } catch { }
    }
    Start-Sleep -Milliseconds 300

    $edit = Find-ById $win 'EditTimersButton'
    if ($edit) {
        $edit.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        Start-Sleep -Milliseconds 700
    } elseif (-not (Find-ById $win 'DoneButton')) {
        throw 'the Edit timer button was not found'
    }

    $items = $win.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        (New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::DataItem)))

    # Match the name the script created: "Edit timer, <label>, ...". If more
    # than one matches, the last one is the newest card in the list.
    $target = $null
    foreach ($item in $items) {
        if ($item.Current.Name.StartsWith("Edit timer, $label,")) {
            $target = $item
        }
    }
    if (-not $target) { throw "the Clock timer '$label' was not found" }

    $delete = Find-ById $target 'DeleteButton'
    if (-not $delete) { throw 'the Delete button was not found' }
    $delete.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 800

    # Leave edit mode so the next command sees the normal page.
    $done = Find-ById $win 'DoneButton'
    if ($done) {
        try {
            $done.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        } catch { }
    }

    Write-Output 'OK'
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
