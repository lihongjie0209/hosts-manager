[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][ValidateRange(1,2147483647)][int]$idApp,
    [Parameter(Mandatory=$true)][ValidateNotNullOrEmpty()][string]$OutDir
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
if (-not ('HmCaptionCheck' -as [type])) {
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
public static class HmCaptionCheck {
    [StructLayout(LayoutKind.Sequential)]
    struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    struct MouseInput { public int dx,dy; public uint data,flags,time; public UIntPtr extra; }
    [StructLayout(LayoutKind.Sequential)]
    struct Input { public uint type; public MouseInput mouse; }
    [DllImport("shell32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CommandLineToArgvW(string line, out int count);
    [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr mem);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr w, StringBuilder text, int n);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpi);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr w);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr w);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr w);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr w, int cmd);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr w);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr w, out Rect r);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr w, ref Point p);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w, out Rect r);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr w, IntPtr dc, uint flags);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point p);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern bool GetCursorPos(out Point p);
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int vk);
    [DllImport("user32.dll")] static extern uint SendInput(uint n, Input[] inputs, int size);
    public static bool Sandbox(string cmd) {
        int n;
        IntPtr argv = CommandLineToArgvW(cmd, out n);
        if (argv == IntPtr.Zero) return false;
        try {
            if (n != 4) return false;
            string[] a=new string[n];
            for(int i=0;i<n;i++) a[i]=Marshal.PtrToStringUni(Marshal.ReadIntPtr(argv,i*IntPtr.Size));
            return a[1]=="--sandbox" && !String.IsNullOrWhiteSpace(a[2]) && !a[2].StartsWith("--") && a[3]=="--window";
        } finally { LocalFree(argv); }
    }
    public static Point Cursor() {
        Point p;
        if(!GetCursorPos(out p)) throw new Exception("Cannot read cursor");
        return p;
    }
    public static void Validate(IntPtr w, uint id) {
        uint actual;
        StringBuilder cls=new StringBuilder(128);
        if (GetWindowThreadProcessId(w,out actual)==0 || actual!=id ||
            GetClassName(w,cls,128)==0 || cls.ToString()!="Zed::Window" ||
            !IsWindowVisible(w) || IsIconic(w)) throw new Exception("Wrong window or state");
        if (GetDpiForWindow(w)!=192) throw new Exception("Expected 200% DPI (192)");
    }
    static Point Center(IntPtr w,int slot) {
        Rect r;
        if(!GetClientRect(w,out r) || r.Right<600 || r.Bottom<200) throw new Exception("Invalid client area");
        // 200% scaling, 46 DIP per button, 34 DIP high.
        Point p=new Point(r.Right-(46+92*slot),34);
        if(!ClientToScreen(w,ref p)) throw new Exception("ClientToScreen failed");
        return p;
    }
    public static void Click(IntPtr w,uint id,int slot,bool maximized) {
        Validate(w,id);
        if(slot<0 || slot>2) throw new Exception("Bad slot");
        Point p=Center(w,slot);
        if(GetForegroundWindow()!=w || WindowFromPoint(p)!=w || IsZoomed(w)!=maximized)
            throw new Exception("Window covered, moved, inactive, or in unexpected state");
        if(!SetCursorPos(p.X,p.Y)) throw new Exception("Cannot position mouse");
        Thread.Sleep(180);
        Validate(w,id);
        if(GetForegroundWindow()!=w || IsZoomed(w)!=maximized || Center(w,slot)!=p || Cursor()!=p ||
           GetAsyncKeyState(1)<0 || GetAsyncKeyState(2)<0 || WindowFromPoint(p)!=w)
            throw new Exception("Unexpected focus, pointer or window change, no click sent");
        Input[] click=new Input[2];
        click[0].mouse.flags=2; click[1].mouse.flags=4;
        uint sent=SendInput(2,click,Marshal.SizeOf(typeof(Input)));
        if(sent==1) SendInput(1,new Input[]{click[1]},Marshal.SizeOf(typeof(Input)));
        if(sent!=2) throw new Exception("SendInput failed");
    }
    public static void Capture(IntPtr w,uint id,string path) {
        Validate(w,id);
        Rect r;
        if(!GetWindowRect(w,out r)) throw new Exception("Cannot read window bounds");
        using(Bitmap bmp=new Bitmap(r.Right-r.Left,r.Bottom-r.Top)) {
            using(Graphics g=Graphics.FromImage(bmp)) {
                IntPtr dc=g.GetHdc();
                try { if(!PrintWindow(w,dc,2)) throw new Exception("PrintWindow failed"); }
                finally { g.ReleaseHdc(dc); }
            }
            bmp.Save(path,ImageFormat.Png);
        }
    }
}
'@
}
$proc = Get-Process -Id $idApp
[void]$proc.Handle
$cim = Get-CimInstance -ClassName Win32_Process -Filter "ProcessId=$idApp"
if ($proc.ProcessName -ne 'hosts-manager' -or $cim.Name -ne 'hosts-manager.exe' -or
    !$cim.CommandLine -or ![HmCaptionCheck]::Sandbox($cim.CommandLine) -or
    ((Get-Date) - $proc.StartTime).TotalMinutes -gt 15 -or $proc.HasExited) {
    throw 'Refusing to operate on anything but a newly started hosts-manager.exe --sandbox DIR --window'
}
function Wait-HmState([string]$label,[scriptblock]$predicate) {
    $timer=[Diagnostics.Stopwatch]::StartNew()
    while($timer.Elapsed.TotalSeconds -lt 8) {
        $proc.Refresh()
        if ($proc.HasExited) {throw "Process exited during $label"}
        if (& $predicate) {Write-Output "PASS $label"; Start-Sleep -Milliseconds 500; return}
        Start-Sleep -Milliseconds 100
    }
    throw "Timed out during $label"
}
function Restore-HmWindow {
    [void][HmCaptionCheck]::ShowWindowAsync($hwnd,9)
    Start-Sleep -Milliseconds 350
    [void][HmCaptionCheck]::SetForegroundWindow($hwnd)
    Wait-HmState 'restore and activate' {
        ![HmCaptionCheck]::IsIconic($hwnd) -and ![HmCaptionCheck]::IsZoomed($hwnd) -and
        [HmCaptionCheck]::GetForegroundWindow() -eq $hwnd
    }
}
$folder = [IO.Directory]::CreateDirectory($OutDir).FullName
$prev=[HmCaptionCheck]::SetThreadDpiAwarenessContext([IntPtr](-4))
if ($prev -eq [IntPtr]::Zero) {throw 'DPI context unavailable'}
$original=$null
try {
    $original=[HmCaptionCheck]::Cursor()
    Wait-HmState 'sandbox process and window' {
        $proc.MainWindowHandle -ne [IntPtr]::Zero -and $proc.MainWindowTitle -eq 'Hosts Manager'
    }
    $hwnd=$proc.MainWindowHandle
    Restore-HmWindow
    [HmCaptionCheck]::Capture($hwnd,$idApp,(Join-Path $folder 'normal.png'))
    [HmCaptionCheck]::Click($hwnd,$idApp,2,$false)
    Wait-HmState 'minimize' { [HmCaptionCheck]::IsIconic($hwnd) }
    Restore-HmWindow
    [HmCaptionCheck]::Click($hwnd,$idApp,1,$false)
    Wait-HmState 'maximize' { [HmCaptionCheck]::IsZoomed($hwnd) }
    [HmCaptionCheck]::Capture($hwnd,$idApp,(Join-Path $folder 'maximized.png'))
    [HmCaptionCheck]::Click($hwnd,$idApp,1,$true)
    Wait-HmState 'unmaximize' { ![HmCaptionCheck]::IsZoomed($hwnd) -and ![HmCaptionCheck]::IsIconic($hwnd) }
    [HmCaptionCheck]::Click($hwnd,$idApp,0,$false)
    if (!$proc.WaitForExit(10000)) { throw 'Close failed to exit' }
    if ($proc.ExitCode -ne 0) {throw "Unexpected exit code $($proc.ExitCode)"}
    "PASS close and exit, screenshots in $folder"
} finally {
    if ($null -ne $original) { [void][HmCaptionCheck]::SetCursorPos($original.X,$original.Y) }
    [void][HmCaptionCheck]::SetThreadDpiAwarenessContext($prev)
}
