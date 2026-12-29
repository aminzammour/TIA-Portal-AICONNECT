using System;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Text;
using System.Threading;

namespace Tia.Tools.Fixtures
{
    /// <summary>
    /// Records processes launched by tia-mcp tooling so scripts/kill-orphans.ps1 can stop exactly those and
    /// nothing else. One tab-separated line per launched process:
    /// <c>kind pid start_utc_ticks owner_pid owner_start_utc_ticks launcher recorded_utc</c>.
    /// The start time guards against pid reuse; the owner (the process that launched it) tells whether the
    /// entry is an orphan (owner gone, process still alive). Same format as the worker's SessionHandlers.
    /// </summary>
    internal static class PidLog
    {
        /// <summary>%LOCALAPPDATA%\tia-mcp\launched-pids.txt</summary>
        public static string GlobalFile =>
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "tia-mcp", "launched-pids.txt");

        /// <summary>Append a record to the global file and, if given, to <paramref name="extraFile"/>. Never throws.</summary>
        public static void Record(string kind, int pid, string launcher, string extraFile, TextWriter log)
        {
            string line;
            try
            {
                var self = Process.GetCurrentProcess();
                line = string.Join("\t",
                    kind,
                    pid.ToString(CultureInfo.InvariantCulture),
                    StartTicks(pid),
                    self.Id.ToString(CultureInfo.InvariantCulture),
                    self.StartTime.ToUniversalTime().Ticks.ToString(CultureInfo.InvariantCulture),
                    launcher,
                    DateTime.UtcNow.ToString("o", CultureInfo.InvariantCulture));
            }
            catch (Exception e) when (e is InvalidOperationException || e is System.ComponentModel.Win32Exception || e is NotSupportedException)
            {
                log.WriteLine("warn: cannot describe pid " + pid + " for the pid log: " + e.Message);
                return;
            }
            Append(GlobalFile, line, log);
            if (!string.IsNullOrEmpty(extraFile))
                Append(extraFile, line, log);
        }

        private static string StartTicks(int pid)
        {
            try
            {
                using (var p = Process.GetProcessById(pid))
                    return p.StartTime.ToUniversalTime().Ticks.ToString(CultureInfo.InvariantCulture);
            }
            catch (Exception e) when (e is ArgumentException || e is InvalidOperationException || e is System.ComponentModel.Win32Exception)
            {
                return "0";
            }
        }

        private static void Append(string file, string line, TextWriter log)
        {
            for (var attempt = 0; attempt < 5; attempt++)
            {
                try
                {
                    Directory.CreateDirectory(Path.GetDirectoryName(file));
                    using (var fs = new FileStream(file, FileMode.Append, FileAccess.Write, FileShare.ReadWrite))
                    using (var w = new StreamWriter(fs, new UTF8Encoding(false)))
                        w.Write(line + "\r\n");
                    return;
                }
                catch (IOException) when (attempt < 4)
                {
                    Thread.Sleep(50);
                }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is NotSupportedException)
                {
                    log.WriteLine("warn: cannot write pid log " + file + ": " + e.Message);
                    return;
                }
            }
        }
    }
}
