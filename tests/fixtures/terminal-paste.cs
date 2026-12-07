// Isolated ConPTY fixture. Input is copied byte-for-byte to a private test file, never evaluated.
using System;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;

class TerminalPaste {
    [DllImport("kernel32.dll")] static extern IntPtr GetStdHandle(int id);
    [DllImport("kernel32.dll")] static extern bool GetConsoleMode(IntPtr handle, out uint mode);
    [DllImport("kernel32.dll")] static extern bool SetConsoleMode(IntPtr handle, uint mode);
    [DllImport("kernel32.dll")] static extern bool ReadFile(IntPtr handle, [Out] byte[] buffer, int size, out int read, IntPtr unused);

    static int Main() {
        string mode = Path.GetFileNameWithoutExtension(Assembly.GetExecutingAssembly().Location);
        string root = Environment.GetEnvironmentVariable("PHOENIX_KEY_RECEIPT");
        if (String.IsNullOrEmpty(root) || (mode != "plain" && mode != "framed")) return 1;
        string receipt = root + "." + mode;
        var input = GetStdHandle(-10);
        var output = GetStdHandle(-11);
        uint flags;
        if (!SetConsoleMode(input, 0x200) || !GetConsoleMode(output, out flags) || !SetConsoleMode(output, flags | 4)) return 1;
        using (var trace = new FileStream(receipt, FileMode.CreateNew, FileAccess.Write, FileShare.ReadWrite)) {
            Console.Write(mode == "framed" ? "\x1b[?2004h" : "\x1b[?2004l");
            Console.Out.Flush();
            File.WriteAllText(receipt + ".ready", "");
            var bytes = new byte[4096];
            int n;
            while (ReadFile(input, bytes, bytes.Length, out n, IntPtr.Zero) && n > 0) {
                trace.Write(bytes, 0, n);
                trace.Flush();
            }
        }
        return 0;
    }
}
