# Local native-window test only. Keep the previous clipboard in memory, never in a file
# or in the trace. Refuse formats we can't round-trip and never replace a newer user copy.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type 'using System.Runtime.InteropServices; public static class Sequence { [DllImport("user32.dll")] public static extern uint GetClipboardSequenceNumber(); }'
$original = [Windows.Forms.Clipboard]::GetDataObject()
$backup = New-Object Windows.Forms.DataObject
if ($null -ne $original) {
    foreach ($format in $original.GetFormats($false)) {
        $item = $original.GetData($format, $false)
        if ($item -is [Drawing.Image]) { $item = $item.Clone() }
        elseif ($item -is [IO.MemoryStream]) { $item = [IO.MemoryStream]::new($item.ToArray()) }
        elseif ($item -isnot [string] -and $item -isnot [byte[]] -and $item -isnot [string[]]) { throw 'Current clipboard cannot be safely restored; native paste test skipped.' }
        $backup.SetData($format, $false, $item)
    }
}
$mine = $null
$expected = [Sequence]::GetClipboardSequenceNumber()
try {
    [Console]::WriteLine('ready')
    while ($null -ne ($cmd = [Console]::ReadLine())) {
        if ($cmd -eq 'quit') { break }
        if ([Sequence]::GetClipboardSequenceNumber() -ne $expected) { throw 'Clipboard changed outside the test.' }
        $width = if ($cmd -eq 'amber') { 96 } else { 64 }
        $bitmap = [Drawing.Bitmap]::new($width,64)
        $g = [Drawing.Graphics]::FromImage($bitmap)
        $g.Clear([Drawing.Color]::FromArgb(33,36,51))
        if ($cmd -eq 'amber') { $g.FillEllipse([Drawing.Brushes]::Orange,26,9,44,44) }
        else { $g.FillRectangle([Drawing.Brushes]::DeepSkyBlue,8,12,18,40); $g.FillRectangle([Drawing.Brushes]::LightBlue,34,22,18,30) }
        $g.Dispose()
        $data = [Windows.Forms.DataObject]::new()
        $data.SetImage($bitmap)
        foreach ($flag in @('CanIncludeInClipboardHistory','CanUploadToCloudClipboard')) { $data.SetData($flag, $false, [IO.MemoryStream]::new([byte[]](0,0,0,0))) }
        [Windows.Forms.Clipboard]::SetDataObject($data,$true)
        $bitmap.Dispose()
        $mine = $expected = [Sequence]::GetClipboardSequenceNumber()
        [Console]::WriteLine('image')
    }
} finally {
    if ($null -ne $mine -and [Sequence]::GetClipboardSequenceNumber() -eq $mine) {
        if ($backup.GetFormats($false).Length) { [Windows.Forms.Clipboard]::SetDataObject($backup,$true) }
        else { [Windows.Forms.Clipboard]::Clear() }
    }
}
