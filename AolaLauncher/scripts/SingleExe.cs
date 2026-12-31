// SPDX-License-Identifier: MPL-2.0
// Single download for Windows x64. The launcher exits before the player, login
// and workshop do, so keep a versioned, verified runtime in the user's profile.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Cryptography;
using System.Text;
using System.Threading;

#if LOCAL_DLSS
[assembly: AssemblyTitle("星启 · ASH 本机 DLSS 测试版（请勿分发）")]
#else
[assembly: AssemblyTitle("星启 · 奥拉星登录器 ASH 优化版")]
#endif
[assembly: AssemblyProduct("星启 · 奥拉星登录器 ASH 优化版")]
[assembly: AssemblyDescription("免费社区学习交流版 · Windows x64")]
[assembly: AssemblyVersion("1.0.0.0")]
[assembly: AssemblyFileVersion("1.0.0.0")]

internal static class SingleExe
{
    static Stream Resource(string name)
    {
        Stream s = Assembly.GetExecutingAssembly().GetManifestResourceStream(name);
        if (s == null) throw new InvalidDataException("缺少程序资源 " + name);
        return s;
    }

    static string Hash(Stream input)
    {
        using (var sha = SHA256.Create())
            return BitConverter.ToString(sha.ComputeHash(input)).Replace("-", "");
    }

    static void CheckDirectory(string path)
    {
        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("程序目录不能使用符号链接或目录联接。");
    }

    static void Verify(string path, Dictionary<string, string> expected)
    {
        CheckDirectory(path);
        int count = Directory.GetFileSystemEntries(path).Length;
#if LOCAL_DLSS
        string dlss = Path.Combine(path, "dlss-local");
        CheckDirectory(dlss);
        count += Directory.GetFileSystemEntries(dlss).Length - 1;
#endif
        if (count != expected.Count)
            throw new InvalidDataException("程序目录内出现额外文件或缺少组件。");
        foreach (var item in expected) {
            string file = Path.Combine(path, item.Key);
            if ((File.GetAttributes(file) & (FileAttributes.ReparsePoint | FileAttributes.Directory)) != 0)
                throw new InvalidDataException("异常组件 " + item.Key);
            using (var s = File.OpenRead(file)) {
                if (!String.Equals(Hash(s), item.Value, StringComparison.Ordinal))
                    throw new InvalidDataException("组件校验失败 " + item.Key);
            }
        }
    }

    static string Prepare()
    {
        var expected = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        string id;
        using (var list = Resource("files.sha256")) {
            id = Hash(list);
            list.Position = 0;
            using (var reader = new StreamReader(list, Encoding.UTF8)) {
                string line;
                while ((line = reader.ReadLine()) != null) {
                    if (line.Length < 67 || line.Substring(64, 2) != "  ")
                        throw new InvalidDataException("清单格式错误。");
                    string name = line.Substring(66);
                    string leaf = name;
#if LOCAL_DLSS
                    if (name.StartsWith("dlss-local/", StringComparison.Ordinal))
                        leaf = name.Substring("dlss-local/".Length);
#endif
                    if (leaf.Length == 0 || leaf != Path.GetFileName(leaf) || leaf == "." || leaf == ".." ||
                        leaf.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
                        throw new InvalidDataException("清单中包含无效文件名。");
                    expected.Add(name, line.Substring(0, 64));
                }
            }
        }
        string appData = Environment.GetEnvironmentVariable("LOCALAPPDATA");
        if (String.IsNullOrWhiteSpace(appData) || !Path.IsPathRooted(appData))
            throw new IOException("无法定位用户本地应用数据目录。");
        string data = Path.Combine(appData, "AolaLauncherDev");
        string parent = Path.Combine(data, "Runtime");
        Directory.CreateDirectory(data);
        CheckDirectory(data);
        Directory.CreateDirectory(parent);
        CheckDirectory(parent);
#if LOCAL_DLSS
        string target = Path.Combine(parent, "ASH-Local-DLSS-" + id.Substring(0, 20));
#else
        string target = Path.Combine(parent, "ASH-1.0.0-" + id.Substring(0, 20));
#endif
        using (var mutex = new Mutex(false, @"Local\Xingqi.ASH." + id)) {
            try {
                if (!mutex.WaitOne(TimeSpan.FromSeconds(90))) throw new TimeoutException("其他启动进程正在准备程序文件。");
            } catch (AbandonedMutexException) { /* check the directory again below */ }
            try {
                if (Directory.Exists(target)) {
                    try {
                        Verify(target, expected);
                    } catch (Exception) {
                        Console.Error.WriteLine("请关闭星启，将以下运行目录移走后重新启动。请保留上级目录中的个人设置。");
                        Console.Error.WriteLine(target);
                        throw;
                    }
                } else {
                    Console.WriteLine("首次启动，正在准备并校验星启运行组件…");
                    string stage = Path.Combine(parent, "prepare-" + Guid.NewGuid().ToString("N"));
                    Directory.CreateDirectory(stage);
                    CheckDirectory(stage);
#if LOCAL_DLSS
                    Directory.CreateDirectory(Path.Combine(stage, "dlss-local"));
#endif
                    using (var stream = Resource("runtime.zip"))
                    using (var zip = new ZipArchive(stream, ZipArchiveMode.Read)) {
                        if (zip.Entries.Count != expected.Count) throw new InvalidDataException("资源数量不符。");
                        foreach (var file in zip.Entries) {
                            if (!expected.ContainsKey(file.FullName)) throw new InvalidDataException("程序资源清单不符。");
                            using (var input = file.Open())
                            using (var output = new FileStream(Path.Combine(stage, file.FullName), FileMode.CreateNew, FileAccess.Write, FileShare.None))
                                input.CopyTo(output);
                        }
                    }
                    Verify(stage, expected);
                    Directory.Move(stage, target);
                }
            } finally { mutex.ReleaseMutex(); }
        }
        return target;
    }

    // Quote each argument for CommandLineToArgvW without invoking a shell.
    static string Quote(string value)
    {
        var result = new StringBuilder("\"");
        int pending = 0;
        foreach (char c in value) {
            if (c == '\\') { pending++; continue; }
            result.Append('\\', c == '"' ? pending * 2 + 1 : pending);
            result.Append(c);
            pending = 0;
        }
        return result.Append('\\', pending * 2).Append('"').ToString();
    }

    [STAThread]
    static int Main(string[] args)
    {
        try {
            string dir = Prepare();
            if (args.Length == 1 && args[0] == "--verify") {
                Console.WriteLine("OK " + dir);
                return 0;
            }
            bool workshop = args.Length == 1 && args[0] == "--workshop";
            int first = args.Length > 0 && (args[0] == "--dx12-60" || args[0] == "--dx12-60-fsr1") ? 1 : 0;
            if (args.Length > first + 1 && (args[first] == "play" || args[first] == "replay"))
                args[first + 1] = Path.GetFullPath(args[first + 1]);
            var psi = new ProcessStartInfo {
                FileName = Path.Combine(dir, workshop ? "xingqi-workshop.exe" : "xingqi-launcher.exe"),
                WorkingDirectory = dir,
                Arguments = workshop ? "" : String.Join(" ", Array.ConvertAll(args, Quote)),
                UseShellExecute = false
            };
            psi.EnvironmentVariables.Remove("XINGQI_SESSION_DLSS");
#if LOCAL_DLSS
            if (first == 0 && !workshop) {
                psi.EnvironmentVariables["XINGQI_SESSION_DLSS"] = "1";
                psi.EnvironmentVariables["AOLA_PERF_DIR"] = Path.Combine(
                    Environment.GetEnvironmentVariable("LOCALAPPDATA"), "AolaLauncherDev", "Perf-Local-DLSS");
            }
#endif
            using (var child = Process.Start(psi)) {
                if (workshop) return 0;
                child.WaitForExit();
                return child.ExitCode;
            }
        } catch (Exception error) {
            Console.Error.WriteLine("星启启动失败，" + error.Message);
            if (args.Length == 0 && !Console.IsInputRedirected) {
                Console.Error.WriteLine("按回车键退出。");
                Console.ReadLine();
            }
            return 1;
        }
    }
}
