# Creates and starts a timer in the Windows Clock app (Alarms & Clock).
# Invoked by Island with ISLAND_CLOCK_MINUTES and ISLAND_CLOCK_LABEL set.
# Uses UI Automation because the Clock app exposes no public timer API.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes

    $totalMinutes = [int]$env:ISLAND_CLOCK_MINUTES
    if ($totalMinutes -lt 1) { throw 'minutes must be positive' }
    $hours = [int][math]::Floor($totalMinutes / 60)
    $mins = [int]($totalMinutes % 60)
    $label = $env:ISLAND_CLOCK_LABEL
    if ([string]::IsNullOrWhiteSpace($label)) { $label = "Island $totalMinutes min" }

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
            if (Find-ById $w 'TimerButton') { return $w }
            # Clock may still be showing timer edit mode from a previous command.
            if (Find-ById $w 'AddTimerButton') { return $w }
            if (Find-ById $w 'DoneButton') { return $w }
            if (Find-ById $w 'TimerViewGrid') { return $w }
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

    # The protocol opens the Timer tab, but select it explicitly if needed.
    $timerTab = Find-ById $win 'TimerButton'
    if ($timerTab) {
        try {
            $selection = $timerTab.GetCurrentPattern(
                [System.Windows.Automation.SelectionItemPattern]::Pattern)
            if ($selection) { $selection.Select() }
        } catch { }
    }
    Start-Sleep -Milliseconds 300

    # Leave edit mode from a previous cancel/delete so the Add flow is normal.
    $done = Find-ById $win 'DoneButton'
    if ($done) {
        try {
            $done.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
            Start-Sleep -Milliseconds 500
        } catch { }
    }

    $add = $null
    for ($i = 0; $i -lt 20; $i++) {
        $add = Find-ById $win 'AddTimerButton'
        if ($add) { break }
        Start-Sleep -Milliseconds 150
    }
    if (-not $add) { throw 'the Add new timer button was not found' }
    $add.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 700

    function Set-Picker($name, $value) {
        $all = $win.FindAll([System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($e in $all) {
            if ($e.Current.Name -eq $name -and $e.Current.ClassName -eq 'LoopingPicker') {
                $pattern = $e.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
                $pattern.SetValue($value)
                return
            }
        }
        throw "the $name picker was not found"
    }

    Set-Picker 'hours' ('{0:D2}' -f $hours)
    Set-Picker 'minutes' ('{0:D2}' -f $mins)
    Set-Picker 'seconds' '00'
    Start-Sleep -Milliseconds 300

    $all = $win.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($e in $all) {
        if ($e.Current.Name -eq 'Timer name' -and
            $e.Current.ControlType.ProgrammaticName -eq 'ControlType.Edit') {
            $namePattern = $e.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
            $namePattern.SetValue($label)
            break
        }
    }

    $save = Find-ById $win 'PrimaryButton'
    if (-not $save) { throw 'the Save button was not found' }
    $save.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Seconds 1

    # Save leaves the timer stopped; press Start on the card we just created.
    $target = $null
    for ($i = 0; $i -lt 30; $i++) {
        $all = $win.FindAll([System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($e in $all) {
            if ($e.Current.ControlType.ProgrammaticName -eq 'ControlType.DataItem' -and
                $e.Current.Name.StartsWith("Edit timer, $label,")) {
                $target = $e
            }
        }
        if ($target) { break }
        Start-Sleep -Milliseconds 150
    }
    if (-not $target) { throw 'the new timer did not appear in the list' }

    $play = Find-ById $target 'TimerPlayPauseButton'
    if (-not $play) { throw 'the Start button was not found' }
    if ($play.Current.Name -eq 'Start') {
        $play.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }

    Write-Output 'OK'
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
