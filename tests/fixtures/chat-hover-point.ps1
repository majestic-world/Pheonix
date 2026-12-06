# Locate newly painted pixels inside one unchanged, accessible message surface.
# Consume existing window captures only: no desktop, pointer, or clipboard access.
param([string]$Before, [string]$After, [int]$X, [int]$Y, [int]$Width, [int]$Height)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$a = [Drawing.Bitmap]::new($Before)
$b = [Drawing.Bitmap]::new($After)
try {
    if ($a.Size -ne $b.Size) { throw 'Window resized between hover captures.' }
    $left = $b.Width; $right = -1; $top = $b.Height; $bottom = -1
    for ($j = [Math]::Max(0,$Y); $j -lt [Math]::Min($b.Height,$Y+$Height); $j++) {
        for ($i = [Math]::Max(0,$X); $i -lt [Math]::Min($b.Width,$X+$Width); $i++) {
            if ($a.GetPixel($i,$j).ToArgb() -ne $b.GetPixel($i,$j).ToArgb()) {
                $left = [Math]::Min($left,$i); $right = [Math]::Max($right,$i)
                $top = [Math]::Min($top,$j); $bottom = [Math]::Max($bottom,$j)
            }
        }
    }
    if ($right -le $left -or $bottom -le $top -or ($right-$left) -gt $Width/3) { throw 'No isolated hover icon in the message surface.' }
    ConvertTo-Json -Compress -InputObject @([int](($left+$right)/2),[int](($top+$bottom)/2))
} finally { $a.Dispose(); $b.Dispose() }
