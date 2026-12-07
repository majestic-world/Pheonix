# Local native-window test only. Keep the previous clipboard in memory, never in a file
# or in the trace. Refuse formats we can't round-trip and never replace a newer user copy.
param([string]$Expected64, [string]$Marker, [uint32]$SourcePid)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Sequence {
    [DllImport("user32.dll")] public static extern uint GetClipboardSequenceNumber();
    [DllImport("user32.dll")] public static extern bool OpenClipboard(IntPtr owner);
    [DllImport("user32.dll")] public static extern bool CloseClipboard();
    [DllImport("user32.dll")] static extern IntPtr GetClipboardOwner();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    public static uint OwnerPid() {
        uint pid = 0;
        IntPtr owner = GetClipboardOwner();
        if (owner != IntPtr.Zero) GetWindowThreadProcessId(owner, out pid);
        return pid;
    }
}
'@
$expected = [Sequence]::GetClipboardSequenceNumber()
$original = [Windows.Forms.Clipboard]::GetDataObject()
$backup = New-Object Windows.Forms.DataObject
if ($null -ne $original) {
    foreach ($format in $original.GetFormats($false)) {
        $item = $original.GetData($format, $false)
        if ($item -is [Drawing.Image]) { $item = $item.Clone() }
        elseif ($item -is [IO.MemoryStream]) { $item = [IO.MemoryStream]::new($item.ToArray()) }
        elseif ($item -isnot [string] -and $item -isnot [byte[]] -and $item -isnot [string[]]) { throw 'Current clipboard cannot be safely restored; refusing clipboard test.' }
        $backup.SetData($format, $false, $item)
    }
}
$mine = $null
$locked = $false
if ([Sequence]::GetClipboardSequenceNumber() -ne $expected) { throw 'Clipboard changed while taking the in-memory backup.' }
if ($Expected64) {
    $wanted = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Expected64)).Replace("`n","`r`n")
    if (!$SourcePid -or !$Marker -or !$wanted.Contains($Marker)) { throw 'Missing isolated fixture identity.' }
}
try {
    [Console]::WriteLine('ready')
    while ($null -ne ($cmd = [Console]::ReadLine())) {
        if ($cmd -eq 'quit') { break }
        if ($Marker -and !$Expected64 -and $cmd -eq 'lock') {
            if (![Sequence]::OpenClipboard([IntPtr]::Zero)) { throw 'Could not lock the clipboard for the test.' }
            $locked = $true
            [Console]::WriteLine('locked')
            continue
        }
        if ($locked -and $cmd -eq 'unlock') {
            if (![Sequence]::CloseClipboard()) { throw 'Could not unlock the clipboard.' }
            $locked = $false
            if ([Sequence]::GetClipboardSequenceNumber() -ne $expected) { throw 'A failed copy changed the clipboard.' }
            [Console]::WriteLine('unlocked')
            continue
        }
        if ($Marker -and !$Expected64 -and $cmd -eq 'copied') {
            $sequence = [Sequence]::GetClipboardSequenceNumber()
            $owner = [Sequence]::OwnerPid()
            if ($sequence -eq $expected -or ($owner -and $owner -ne $SourcePid)) { throw 'Fixture did not replace the clipboard.' }
            if (![Windows.Forms.Clipboard]::GetText().Contains($Marker) -or [Sequence]::GetClipboardSequenceNumber() -ne $sequence) { throw 'Clipboard is not the fixture selection.' }
            $mine = $sequence
            [Console]::WriteLine('confirmed')
            continue
        }
        if ($Expected64 -or $cmd -notin @('amber','blue','mixed','multiline','page')) { throw 'Invalid clipboard fixture command.' }
        if ([Sequence]::GetClipboardSequenceNumber() -ne $expected) { throw 'Clipboard changed outside the test.' }
        $data = [Windows.Forms.DataObject]::new()
        $bitmap = $null
        if ($cmd -in @('multiline','page')) {
            $text = if ($cmd -eq 'page') { "Elemento: button `$page`r`nPapel: button" } else { "linha um`r`nlinha dois`r`n" }
            $data.SetText($text, [Windows.Forms.TextDataFormat]::UnicodeText)
        } else {
            $width = if ($cmd -eq 'amber') { 96 } else { 64 }
            $bitmap = [Drawing.Bitmap]::new($width,64)
            $g = [Drawing.Graphics]::FromImage($bitmap)
            $g.Clear([Drawing.Color]::FromArgb(33,36,51))
            if ($cmd -eq 'amber') { $g.FillEllipse([Drawing.Brushes]::Orange,26,9,44,44) }
            else { $g.FillRectangle([Drawing.Brushes]::DeepSkyBlue,8,12,18,40); $g.FillRectangle([Drawing.Brushes]::LightBlue,34,22,18,30) }
            $g.Dispose()
            $data.SetImage($bitmap)
            if ($cmd -eq 'mixed') { $data.SetText("linha 1`tvalor", [Windows.Forms.TextDataFormat]::UnicodeText) }
        }
        foreach ($flag in @('CanIncludeInClipboardHistory','CanUploadToCloudClipboard')) { $data.SetData($flag, $false, [IO.MemoryStream]::new([byte[]](0,0,0,0))) }
        [Windows.Forms.Clipboard]::SetDataObject($data,$true)
        if ($bitmap) { $bitmap.Dispose() }
        $mine = $expected = [Sequence]::GetClipboardSequenceNumber()
        if ($bitmap) { [Console]::WriteLine('image') } else { [Console]::WriteLine('text') }
    }
} finally {
    if ($locked) { [void][Sequence]::CloseClipboard() }
    try {
        if ($Expected64) {
            # Only compare after the real copy click, in this process. Never paste, log, or
            # return clipboard text. GPUI's OpenClipboard(NULL) can leave no owner HWND.
            $end = [DateTime]::UtcNow.AddSeconds(2)
            do {
                $written = [Sequence]::GetClipboardSequenceNumber()
                if ($written -ne $expected) { break }
                Start-Sleep -Milliseconds 15
            } while ([DateTime]::UtcNow -lt $end)
            if ($written -eq $expected) { throw 'Copy did not write to the clipboard.' }
            $owner = [Sequence]::OwnerPid()
            if ($owner -and $owner -ne $SourcePid) { throw 'A different application changed the clipboard.' }
            $actual = [Windows.Forms.Clipboard]::GetText([Windows.Forms.TextDataFormat]::UnicodeText)
            if ([Sequence]::GetClipboardSequenceNumber() -ne $written) { throw 'Clipboard changed during comparison.' }
            if ($owner -eq $SourcePid -or $actual.Contains($Marker)) { $mine = $written }
            if (![string]::Equals($wanted,$actual,[StringComparison]::Ordinal)) { throw 'Copied text did not match the complete original fixture message.' }
        } elseif ($Marker -and !$mine) {
            $written = [Sequence]::GetClipboardSequenceNumber()
            if ($written -ne $expected -and [Windows.Forms.Clipboard]::GetText().Contains($Marker) -and [Sequence]::GetClipboardSequenceNumber() -eq $written) { $mine = $written }
        }
    } finally {
        if ($null -ne $mine -and [Sequence]::GetClipboardSequenceNumber() -eq $mine) {
            if ($backup.GetFormats($false).Length) { [Windows.Forms.Clipboard]::SetDataObject($backup,$true) }
            else { [Windows.Forms.Clipboard]::Clear() }
        }
    }
}
