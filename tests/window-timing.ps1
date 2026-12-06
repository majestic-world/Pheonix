param([Parameter(Mandatory)][string]$Executable,[Parameter(Mandatory)][string]$Directory,[Parameter(Mandatory)][string]$ProfileRoot,[ValidateSet('Startup','Interaction')][string]$Mode='Startup',[int]$Samples=20,[int]$TargetPid,[int]$Green=0x00ff00,[int]$Red=0x0000ff)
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
 [DllImport("user32")] static extern bool ScreenToClient(IntPtr h,ref POINT p);
 [StructLayout(LayoutKind.Sequential)] struct RECT { public int left,top,right,bottom; }
 [DllImport("user32")] static extern bool GetClientRect(IntPtr h,out RECT rect);
 public static int Width(IntPtr h){RECT rect;GetClientRect(h,out rect);return rect.right-rect.left;}
 public static int[] ClientPoint(IntPtr h,double x,double y){var p=new POINT{x=(int)x,y=(int)y};ScreenToClient(h,ref p);return new[]{p.x,p.y};}
 [DllImport("user32")] static extern IntPtr GetDC(IntPtr h);
 [DllImport("user32")] static extern int ReleaseDC(IntPtr h,IntPtr dc);
 [DllImport("gdi32")] static extern uint GetPixel(IntPtr dc,int x,int y);
 [DllImport("user32")] static extern bool PostMessage(IntPtr h,uint m,IntPtr w,IntPtr l);
 [DllImport("user32")] static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
 public static void Init(){SetProcessDpiAwarenessContext((IntPtr)(-4));}
 public static void Click(IntPtr h,int x,int y){IntPtr l=(IntPtr)((y<<16)|x);PostMessage(h,0x200,IntPtr.Zero,l);PostMessage(h,0x201,(IntPtr)1,l);PostMessage(h,0x202,IntPtr.Zero,l);}
 public static void Key(IntPtr h,char c){PostMessage(h,0x100,(IntPtr)Char.ToUpperInvariant(c),(IntPtr)1);PostMessage(h,0x102,(IntPtr)c,(IntPtr)1);PostMessage(h,0x101,(IntPtr)Char.ToUpperInvariant(c),(IntPtr)1);}
 public static uint Pixel(IntPtr h,int x,int y){var p=new POINT{x=x,y=y};ClientToScreen(h,ref p);if(WindowFromPoint(p)!=h)return UInt32.MaxValue;var dc=GetDC(IntPtr.Zero);try{return GetPixel(dc,p.x,p.y);}finally{ReleaseDC(IntPtr.Zero,dc);}}
 public static double Until(IntPtr h,int x,int y,uint color,Stopwatch time){uint actual=0;while(time.ElapsedMilliseconds<4000){actual=Pixel(h,x,y);if(actual==color)return time.Elapsed.TotalMilliseconds;Thread.Sleep(1);}throw new Exception($"At client ({x},{y}) expected 0x{color:x}, got 0x{actual:x} (ffffffff = occluded).");}
 public static void Close(IntPtr h){PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero);}
}
'@
[WindowTiming]::Init()
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
function Find-Bounds($h,$name) {
 $root=[System.Windows.Automation.AutomationElement]::FromHandle($h)
 $condition=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,$name)
 $deadline=[Diagnostics.Stopwatch]::StartNew()
 do {
  $el=$root.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$condition)
  if($el -and $el.Current.BoundingRectangle.Width -gt 0){return $el.Current.BoundingRectangle}
  [Threading.Thread]::Sleep(5)
 }while($deadline.ElapsedMilliseconds -lt 4000)
 throw "Control did not appear: $name"
}
$times=@();$switch=@();$bytes=@()
for($i=0;$i -lt $Samples;$i++){
 if($Mode -eq 'Startup'){
  $psi=[Diagnostics.ProcessStartInfo]::new($Executable);$psi.UseShellExecute=$false;$psi.WorkingDirectory=$Directory;$psi.Environment['LOCALAPPDATA']=$ProfileRoot
  $sw=[Diagnostics.Stopwatch]::StartNew();$p=[Diagnostics.Process]::Start($psi)
  try{do{$p.Refresh();$h=$p.MainWindowHandle;if($p.HasExited -or $sw.ElapsedMilliseconds -gt 4000){throw 'No new Phoenix window'};if($h -eq [IntPtr]::Zero){[Threading.Thread]::Sleep(1)}}while($h -eq [IntPtr]::Zero)
   # Collapse the project rail and observe console pixels filling its former position.
   # Client y includes the 40 px caption drawn by src/title_bar.rs.
   $width=[WindowTiming]::Width($h)
   if($width -lt 780){throw 'Startup reference needs room for the project rail.'}
   $rail=if($width -lt 1100){200}else{232}
   [void][WindowTiming]::Until($h,$rail+90,140,0x191514,$sw)
   [WindowTiming]::Click($h,$rail+32,64);$times+=[WindowTiming]::Until($h,25,140,0x191514,$sw)
   [WindowTiming]::Click($h,30,64);[Threading.Thread]::Sleep(350);$p.Refresh();$bytes+=$p.PrivateMemorySize64
  }finally{if($h){[WindowTiming]::Close($h)};if(!$p.WaitForExit(3500)){throw 'Phoenix did not exit'};$p.Dispose()}
 }else{
  $p=Get-Process -Id $TargetPid;if($p.Path -ne $Executable){throw 'Window does not belong to the supplied executable'};$h=$p.MainWindowHandle
  if($i -eq 0){
   $console=Find-Bounds $h 'Área do terminal';$cell=[WindowTiming]::ClientPoint($h,$console.X+22,$console.Y+11)
   $one=Find-Bounds $h 'Sessão 1: PowerShell';$first=[WindowTiming]::ClientPoint($h,$one.X+$one.Width/2,$one.Y+$one.Height/2)
   $two=Find-Bounds $h 'Sessão 2: PowerShell';$second=[WindowTiming]::ClientPoint($h,$two.X+$two.Width/2,$two.Y+$two.Height/2)
  }
  $sw=[Diagnostics.Stopwatch]::StartNew();[WindowTiming]::Key($h,'g');$times+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Green,$sw)
  $sw.Restart();[WindowTiming]::Click($h,$second[0],$second[1]);$switch+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Red,$sw)
  $sw.Restart();[WindowTiming]::Click($h,$first[0],$first[1]);$switch+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Green,$sw)
  $sw.Restart();[WindowTiming]::Key($h,'r');$times+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Red,$sw)
 }
}
function P95($values){$sorted=@($values|Sort-Object);$sorted[[math]::Ceiling(0.95*$sorted.Count)-1]}
[ordered]@{mode=$Mode;samples=$times;p95_ms=P95 $times;switch_ms=$switch;switch_p95_ms=if($switch.Count){P95 $switch};idle_private_bytes=$bytes}|ConvertTo-Json -Compress
