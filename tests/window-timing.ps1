param([Parameter(Mandatory)][string]$Executable,[Parameter(Mandatory)][string]$Directory,[Parameter(Mandatory)][string]$ProfileRoot,[ValidateSet('Startup','Interaction','Keyboard')][string]$Mode='Startup',[int]$Samples=20,[int]$TargetPid,[int]$Green=0x00ff00,[int]$Red=0x0000ff)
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
 [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort vk,scan; public uint flags,time; public UIntPtr extra; }
 [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int x,y; public uint data,flags,time; public UIntPtr extra; }
 [StructLayout(LayoutKind.Explicit)] struct INPUTDATA { [FieldOffset(0)] public KEYBDINPUT keyboard; [FieldOffset(0)] public MOUSEINPUT mouse; }
 [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTDATA data; }
 [DllImport("user32", SetLastError=true)] static extern uint SendInput(uint count,INPUT[] inputs,int size);
 [DllImport("user32")] static extern IntPtr GetForegroundWindow();
 [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h,IntPtr process);
 [DllImport("user32")] static extern IntPtr GetKeyboardLayout(uint thread);
 [DllImport("user32")] static extern uint MapVirtualKeyEx(uint key,uint mode,IntPtr layout);
 [DllImport("user32")] static extern short GetAsyncKeyState(int key);
 public static void Focus(IntPtr h){
  if(GetForegroundWindow()==h)return;
  SetForegroundWindow(h);var sw=Stopwatch.StartNew();
  while(GetForegroundWindow()!=h){if(sw.ElapsedMilliseconds>1000)throw new Exception("Phoenix must be in the foreground for a physical keyboard measurement.");Thread.Sleep(5);}
 }
 public static void Key(IntPtr h,uint vk){
  if(h==IntPtr.Zero || GetForegroundWindow()!=h)throw new Exception("Phoenix lost foreground focus; refusing to inject input.");
  foreach(int modifier in new[]{0x10,0x11,0x12,0x5b,0x5c})if(GetAsyncKeyState(modifier)<0)throw new Exception("Release keyboard modifiers before measuring input.");
  var layout=GetKeyboardLayout(GetWindowThreadProcessId(h,IntPtr.Zero));
  var scan=(ushort)MapVirtualKeyEx(vk,0,layout);
  if(scan==0)throw new Exception("This layout has no physical key for the requested input.");
  var inputs=new INPUT[2];
  for(int i=0;i<2;i++){inputs[i].type=1;inputs[i].data.keyboard.scan=scan;inputs[i].data.keyboard.flags=i==0?8u:10u;}
  if(SendInput(2,inputs,Marshal.SizeOf(typeof(INPUT)))!=2)throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
 }
 public static uint Pixel(IntPtr h,int x,int y){var p=new POINT{x=x,y=y};ClientToScreen(h,ref p);if(WindowFromPoint(p)!=h)return UInt32.MaxValue;var dc=GetDC(IntPtr.Zero);try{return GetPixel(dc,p.x,p.y);}finally{ReleaseDC(IntPtr.Zero,dc);}}
 public static double Until(IntPtr h,int x,int y,uint color,Stopwatch time){uint actual=0;while(time.ElapsedMilliseconds<4000){actual=Pixel(h,x,y);if(actual==color)return time.Elapsed.TotalMilliseconds;Thread.Sleep(1);}throw new Exception($"At client ({x},{y}) expected 0x{color:x}, got 0x{actual:x} (ffffffff = occluded).");}
 public static void Close(IntPtr h){PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero);}
}
'@
[WindowTiming]::Init()
function Get-TargetWindow {
 $p=Get-Process -Id $TargetPid
 if($p.Path -ne $Executable -or $p.MainWindowHandle -eq [IntPtr]::Zero){throw "PID $TargetPid has no visible window belonging to $Executable"}
 return $p.MainWindowHandle
}
function Read-Receipt($h,$expected) {
 # Untimed end-of-stream fence: the child publishes its receipt only after all prior keys.
 [WindowTiming]::Key($h,0x0d)
 $receipt=Join-Path $ProfileRoot 'key-receipt.txt';$sw=[Diagnostics.Stopwatch]::StartNew()
 while(![IO.File]::Exists($receipt)){if($sw.ElapsedMilliseconds -gt 4000){throw 'The terminal did not acknowledge the end of input'};[Threading.Thread]::Sleep(5)}
 $actual=[IO.File]::ReadAllText($receipt)
 if($actual -cne $expected){throw "Expected '$expected' (exactly one correctly cased character per physical key); received '$actual'"}
 return $actual
}
if($Mode -eq 'Keyboard'){
 $h=Get-TargetWindow;[WindowTiming]::Focus($h)
 $expected=if([Console]::CapsLock){'GR'}else{'gr'}
 [WindowTiming]::Key($h,0x47);[WindowTiming]::Key($h,0x52)
 $actual=Read-Receipt $h $expected
 [ordered]@{mode=$Mode;received=$actual}|ConvertTo-Json -Compress
 return
}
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
  $h=Get-TargetWindow
  if($i -eq 0){
   $console=Find-Bounds $h 'Área do terminal';$cell=[WindowTiming]::ClientPoint($h,$console.X+22,$console.Y+11)
   $one=Find-Bounds $h 'Sessão 1: PowerShell';$first=[WindowTiming]::ClientPoint($h,$one.X+$one.Width/2,$one.Y+$one.Height/2)
   $two=Find-Bounds $h 'Sessão 2: PowerShell';$second=[WindowTiming]::ClientPoint($h,$two.X+$two.Width/2,$two.Y+$two.Height/2)
   $expectedPair=if([Console]::CapsLock){'GR'}else{'gr'}
   [WindowTiming]::Focus($h)
  }
  $sw=[Diagnostics.Stopwatch]::StartNew();[WindowTiming]::Key($h,0x47);$times+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Green,$sw)
  $sw.Restart();[WindowTiming]::Click($h,$second[0],$second[1]);$switch+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Red,$sw)
  $sw.Restart();[WindowTiming]::Click($h,$first[0],$first[1]);$switch+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Green,$sw)
  $sw.Restart();[WindowTiming]::Key($h,0x52);$times+=[WindowTiming]::Until($h,$cell[0],$cell[1],$Red,$sw)
 }
}
if($Mode -eq 'Interaction'){
 [void](Read-Receipt $h ($expectedPair * $Samples))
}
function P95($values){$sorted=@($values|Sort-Object);$sorted[[math]::Ceiling(0.95*$sorted.Count)-1]}
[ordered]@{mode=$Mode;samples=$times;p95_ms=P95 $times;switch_ms=$switch;switch_p95_ms=if($switch.Count){P95 $switch};idle_private_bytes=$bytes}|ConvertTo-Json -Compress
