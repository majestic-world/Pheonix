param([Parameter(Mandatory)][string]$Executable,[Parameter(Mandatory)][string]$Directory,[Parameter(Mandatory)][string]$ProfileRoot,[ValidateSet('Startup','Interaction')][string]$Mode='Startup',[int]$Samples=20,[int]$TargetPid,[int]$CellX,[int]$CellY,[int]$Tab1X,[int]$Tab2X,[int]$TabY,[int]$Green=0x00ff00,[int]$Red=0x0000ff)
$ErrorActionPreference='Stop'
# All coordinates are client pixels. Only observe visible pixels belonging to this window.
Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;
public static class WindowTiming {
 [StructLayout(LayoutKind.Sequential)] struct POINT { public int x,y; }
 [DllImport("user32")] static extern bool ClientToScreen(IntPtr h,ref POINT p);
 [DllImport("user32")] static extern IntPtr WindowFromPoint(POINT p);
 [DllImport("user32")] static extern IntPtr GetDC(IntPtr h);
 [DllImport("user32")] static extern int ReleaseDC(IntPtr h,IntPtr dc);
 [DllImport("gdi32")] static extern uint GetPixel(IntPtr dc,int x,int y);
 [DllImport("user32")] static extern bool PostMessage(IntPtr h,uint m,IntPtr w,IntPtr l);
 [DllImport("user32")] static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
 public static void Init(){SetProcessDpiAwarenessContext((IntPtr)(-4));}
 public static void Click(IntPtr h,int x,int y){IntPtr l=(IntPtr)((y<<16)|x);PostMessage(h,0x200,IntPtr.Zero,l);PostMessage(h,0x201,(IntPtr)1,l);PostMessage(h,0x202,IntPtr.Zero,l);}
 public static void Key(IntPtr h,char c){PostMessage(h,0x100,(IntPtr)Char.ToUpperInvariant(c),(IntPtr)1);PostMessage(h,0x102,(IntPtr)c,(IntPtr)1);PostMessage(h,0x101,(IntPtr)Char.ToUpperInvariant(c),(IntPtr)1);}
 public static uint Pixel(IntPtr h,int x,int y){var p=new POINT{x=x,y=y};ClientToScreen(h,ref p);if(WindowFromPoint(p)!=h)return UInt32.MaxValue;var dc=GetDC(IntPtr.Zero);try{return GetPixel(dc,p.x,p.y);}finally{ReleaseDC(IntPtr.Zero,dc);}}
 public static double Until(IntPtr h,int x,int y,uint color,Stopwatch time){while(time.ElapsedMilliseconds<4000){if(Pixel(h,x,y)==color)return time.Elapsed.TotalMilliseconds;Thread.Sleep(1);}throw new Exception("No visible target pixel; check occlusion, scaling and coordinates.");}
 public static void Close(IntPtr h){PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero);}
}
'@
[WindowTiming]::Init()
$times=@();$switch=@();$bytes=@()
for($i=0;$i -lt $Samples;$i++){
 if($Mode -eq 'Startup'){
  $psi=[Diagnostics.ProcessStartInfo]::new($Executable);$psi.UseShellExecute=$false;$psi.WorkingDirectory=$Directory;$psi.Environment['LOCALAPPDATA']=$ProfileRoot
  $sw=[Diagnostics.Stopwatch]::StartNew();$p=[Diagnostics.Process]::Start($psi)
  try{do{$p.Refresh();$h=$p.MainWindowHandle;if($p.HasExited -or $sw.ElapsedMilliseconds -gt 4000){throw 'No new Phoenix window'};if($h -eq [IntPtr]::Zero){[Threading.Thread]::Sleep(1)}}while($h -eq [IntPtr]::Zero)
   # Wait for the collapsed settings button to be painted before clicking it once.
   [void][WindowTiming]::Until($h,102,22,0x463823,$sw);[WindowTiming]::Click($h,132,30);$times+=[WindowTiming]::Until($h,17,57,0x463823,$sw)
   [WindowTiming]::Click($h,132,30);[Threading.Thread]::Sleep(350);$p.Refresh();$bytes+=$p.PrivateMemorySize64
  }finally{if($h){[WindowTiming]::Close($h)};if(!$p.WaitForExit(3500)){throw 'Phoenix did not exit'};$p.Dispose()}
 }else{
  $p=Get-Process -Id $TargetPid;if($p.Path -ne $Executable){throw 'Window does not belong to the supplied executable'};$h=$p.MainWindowHandle
  $sw=[Diagnostics.Stopwatch]::StartNew();[WindowTiming]::Key($h,'g');$times+=[WindowTiming]::Until($h,$CellX,$CellY,$Green,$sw)
  $sw.Restart();[WindowTiming]::Click($h,$Tab2X,$TabY);$switch+=[WindowTiming]::Until($h,$CellX,$CellY,$Red,$sw)
  $sw.Restart();[WindowTiming]::Click($h,$Tab1X,$TabY);$switch+=[WindowTiming]::Until($h,$CellX,$CellY,$Green,$sw)
  $sw.Restart();[WindowTiming]::Key($h,'r');$times+=[WindowTiming]::Until($h,$CellX,$CellY,$Red,$sw)
 }
}
function P95($values){$sorted=@($values|Sort-Object);$sorted[[math]::Ceiling(0.95*$sorted.Count)-1]}
[ordered]@{mode=$Mode;samples=$times;p95_ms=P95 $times;switch_ms=$switch;switch_p95_ms=if($switch.Count){P95 $switch};idle_private_bytes=$bytes}|ConvertTo-Json -Compress
