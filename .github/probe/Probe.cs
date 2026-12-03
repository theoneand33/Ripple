using System;
using System.Collections.Generic;
using System.Collections.Specialized;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

public static class Probe {
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] static extern void mouse_event(uint f, int dx, int dy, uint d, UIntPtr e);
    [DllImport("user32.dll")] static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern IntPtr GetWindowLongPtrW(IntPtr h, int i);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr h, uint f);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int k);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr GetPropW(IntPtr h, string name);

    static StreamWriter log;
    static uint ripple;
    static int sw, sh;

    static void L(string s) { lock (log) { log.WriteLine(DateTime.Now.ToString("HH:mm:ss.fff") + " " + s); log.Flush(); } }

    static string Cls(IntPtr h) { var b = new StringBuilder(256); GetClassNameW(h, b, 256); return b.ToString(); }

    static string RippleWindows() {
        var sb = new StringBuilder();
        EnumWindows((h, l) => {
            uint pid; GetWindowThreadProcessId(h, out pid);
            if (pid == ripple && IsWindowVisible(h)) {
                RECT r; GetWindowRect(h, out r);
                long ex = GetWindowLongPtrW(h, -20).ToInt64();
                sb.AppendFormat("[{0} {1} ({2},{3})-({4},{5}) ex=0x{6:X} ole={7}] ", h, Cls(h), r.L, r.T, r.R, r.B, ex, GetPropW(h, "OleDropTargetInterface") != IntPtr.Zero);
            }
            return true;
        }, IntPtr.Zero);
        return sb.ToString();
    }

    static void State(string tag) {
        POINT p; GetCursorPos(out p);
        IntPtr h = WindowFromPoint(p);
        IntPtr root = GetAncestor(h, 2);
        uint pid; GetWindowThreadProcessId(root, out pid);
        L(string.Format("{0} cursor=({1},{2}) lbutton={3} under={4} {5} pid={6}{7} | ripple: {8}", tag, p.X, p.Y, GetAsyncKeyState(1) < 0, root, Cls(root), pid, pid == ripple ? " (RIPPLE)" : "", RippleWindows()));
    }

    static void Move(int x, int y) {
        mouse_event(0x8001, x * 65535 / (sw - 1), y * 65535 / (sh - 1), 0, UIntPtr.Zero);
    }

    static void Shot(string path) {
        var bmp = new Bitmap(sw, sh);
        using (var g = Graphics.FromImage(bmp)) g.CopyFromScreen(0, 0, 0, 0, new Size(sw, sh));
        bmp.Save(path);
    }

    public static void Run(int ripplePid, string file, string outDir) {
        SetProcessDpiAwarenessContext(new IntPtr(-4));
        ripple = (uint)ripplePid;
        sw = GetSystemMetrics(0); sh = GetSystemMetrics(1);
        log = new StreamWriter(Path.Combine(outDir, "probe.log"));
        L("screen " + sw + "x" + sh);
        State("start");

        var ui = new Thread(() => {
            var form = new Form { Text = "Drag source", TopMost = true, StartPosition = FormStartPosition.Manual, Location = new Point(60, sh / 2), Size = new Size(320, 200) };
            var label = new Label { Text = "drag me", Dock = DockStyle.Fill, BackColor = Color.LightBlue, TextAlign = ContentAlignment.MiddleCenter };
            label.MouseDown += (s, e) => {
                var data = new DataObject();
                var files = new StringCollection(); files.Add(file);
                data.SetFileDropList(files);
                L("DoDragDrop start");
                var effect = label.DoDragDrop(data, DragDropEffects.Copy | DragDropEffects.Move | DragDropEffects.Link);
                L("DoDragDrop returned " + effect);
            };
            form.Controls.Add(label);
            Application.Run(form);
        });
        ui.SetApartmentState(ApartmentState.STA);
        ui.IsBackground = true;
        ui.Start();
        Thread.Sleep(3000);

        int sx = 60 + 160, sy = sh / 2 + 100;
        Move(sx, sy); Thread.Sleep(300);
        State("on source");
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero); // left down
        Thread.Sleep(200);
        for (int i = 1; i <= 5; i++) { Move(sx + i * 4, sy); Thread.Sleep(50); }
        Thread.Sleep(500);
        State("dragging");
        // Toward the Island, top centre.
        int tx = sw / 2, ty = 18;
        int steps = 60;
        for (int i = 1; i <= steps; i++) {
            int x = sx + (tx - sx) * i / steps, y = sy + (ty - sy) * i / steps;
            Move(x, y); Thread.Sleep(60);
            if (i % 5 == 0 || i > steps - 10) State("step " + i);
        }
        for (int i = 0; i < 30; i++) { Move(tx + (i % 2), ty); Thread.Sleep(100); if (i % 5 == 0) State("hover " + i); }
        Shot(Path.Combine(outDir, "probe-over.png"));
        State("before release");
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero); // left up
        Thread.Sleep(2500);
        State("after release");
        Shot(Path.Combine(outDir, "probe-after.png"));
        log.Close();
    }
}
