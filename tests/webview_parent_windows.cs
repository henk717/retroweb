// Run under Windows/.NET or Wine with Wine Mono, alongside host.exe compiled
// from WV2_HOST_CS. Exercises the exact private watchdog by reflection.
using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;

class ParentWatchTest {
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll")] static extern uint GetCurrentProcessId();
    [DllImport("kernel32.dll")] static extern bool GetProcessTimes(IntPtr h, out long a, out long b, out long c, out long d);
    [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, uint id);
    [DllImport("kernel32.dll")] static extern bool TerminateProcess(IntPtr h, uint exit);
    [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr h, uint timeout);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    static MethodInfo method(string name) {
        return Assembly.LoadFrom("host.exe").GetType("Program").GetMethod(name, BindingFlags.NonPublic | BindingFlags.Static);
    }
    static Process launch(string args) {
        var p = new Process();
        p.StartInfo.FileName = Assembly.GetExecutingAssembly().Location;
        p.StartInfo.Arguments = args;
        p.StartInfo.UseShellExecute = false;
        if (!p.Start()) throw new Exception("process start failed");
        return p;
    }
    static int Main(string[] args) {
        if (args.Length > 0 && args[0] == "child") {
            var m = method("OpenParent");
            uint pid = uint.Parse(args[1]); long stamp = long.Parse(args[2]);
            IntPtr wrong = (IntPtr)m.Invoke(null, new object[] { pid, stamp + 1 });
            if (wrong != IntPtr.Zero) return 11;
            IntPtr h = (IntPtr)m.Invoke(null, new object[] { pid, stamp });
            if (h == IntPtr.Zero) return 12;
            Thread t = new Thread((ParameterizedThreadStart)method("WatchParent").CreateDelegate(typeof(ParameterizedThreadStart)));
            t.IsBackground = true; t.Start(h);
            File.WriteAllText("watchdog-child.pid", GetCurrentProcessId().ToString());
            Thread.Sleep(30000);
            return 13;
        }
        if (args.Length > 0 && args[0] == "parent") {
            long created, exited, kernel, user;
            if (!GetProcessTimes(GetCurrentProcess(), out created, out exited, out kernel, out user)) return 21;
            launch("child " + GetCurrentProcessId() + " " + created);
            Thread.Sleep(30000);
            return 22;
        }
        try {
            if (File.Exists("watchdog-child.pid")) File.Delete("watchdog-child.pid");
            Process p;
            if (args.Length == 2 && args[0] == "ape") {
                p = new Process();
                p.StartInfo.FileName = args[1];
                p.StartInfo.Arguments = "test.exe";
                p.StartInfo.UseShellExecute = false;
                if (!p.Start()) throw new Exception("APE parent start failed");
            } else { p = launch("parent"); }
            for (int i=0; i<200 && !File.Exists("watchdog-child.pid"); i++) Thread.Sleep(50);
            if (!File.Exists("watchdog-child.pid")) throw new Exception("child did not acquire and validate parent handle");
            uint childPid = uint.Parse(File.ReadAllText("watchdog-child.pid"));
            IntPtr child = OpenProcess(0x100000, false, childPid);
            if (child == IntPtr.Zero) throw new Exception("cannot open child");
            if (WaitForSingleObject(child, 0) != 0x102) throw new Exception("child did not stay alive while parent was alive");
            IntPtr parent = OpenProcess(1 | 0x100000, false, (uint)p.Id);
            if (parent == IntPtr.Zero || !TerminateProcess(parent, 9)) throw new Exception("cannot terminate test parent");
            if (WaitForSingleObject(parent, 5000) != 0) throw new Exception("parent did not terminate");
            if (WaitForSingleObject(child, 5000) != 0) throw new Exception("child survived forced parent termination");
            CloseHandle(parent); CloseHandle(child);
            Console.WriteLine("PASS: exact C# host watchdog rejects wrong creation time, stays alive with parent, exits after forced parent termination");
            return 0;
        } catch (Exception e) { Console.Error.WriteLine(e); return 1; }
    }
}
