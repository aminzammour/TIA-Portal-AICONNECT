using System;
using System.IO;
using System.Reflection;
using System.Text;
using Microsoft.Win32;

namespace Tia.Worker.Host
{
    /// <summary>
    /// Worker.V21.exe - minimal, rarely rebuilt host (ADR-0003). It installs the Openness AssemblyResolve
    /// handler, loads Tia.Worker.V21.Handlers.dll from its own folder by reflection and runs
    /// <c>Tia.Worker.Handlers.Entry.Run(string[], TextReader, TextWriter, TextWriter) : int</c>.
    /// No Siemens type is referenced at compile time.
    /// </summary>
    internal static class Program
    {
        /// <summary>Bump on every change of this file (each change re-triggers the Openness firewall approval).</summary>
        public const string HostVersion = "1.0.0";

        private const string HandlersAssembly = "Tia.Worker.V21.Handlers";
        private const string EntryTypeName = "Tia.Worker.Handlers.Entry";
        private const string EnvOverride = "TIA_PUBLICAPI_V21";
        private const string RegistryPath = @"SOFTWARE\Siemens\Automation\Openness\21.0\PublicAPI\21.0.0.0\net48";
        private const string RegistryValue = "Siemens.Engineering.Base";

        private static string _apiDir;
        private static string _baseDir;

        private static int Main(string[] args)
        {
            var utf8 = new UTF8Encoding(false);
            var stdin = new StreamReader(Console.OpenStandardInput(), utf8, false, 1 << 16);
            var stdout = new StreamWriter(Console.OpenStandardOutput(), utf8, 1 << 16) { AutoFlush = false, NewLine = "\n" };
            var stderr = new StreamWriter(Console.OpenStandardError(), utf8) { AutoFlush = true, NewLine = "\n" };
            try
            {
                _baseDir = AppDomain.CurrentDomain.BaseDirectory;
                _apiDir = FindPublicApiDir();
                // Must be registered before any type that touches Openness is loaded (docs/verified-facts.md 1).
                AppDomain.CurrentDomain.AssemblyResolve += Resolve;
                AppDomain.CurrentDomain.SetData("tia-mcp.host_version", HostVersion);
                AppDomain.CurrentDomain.SetData("tia-mcp.publicapi_dir", _apiDir ?? "");
                if (_apiDir == null)
                    stderr.WriteLine("[Worker.V21.Host] WARN TIA Portal V21 Openness PublicAPI not found (registry " +
                                     RegistryPath + " or %" + EnvOverride + "%); Openness calls will fail");

                var asm = Assembly.LoadFrom(Path.Combine(_baseDir, HandlersAssembly + ".dll"));
                var entry = asm.GetType(EntryTypeName, true).GetMethod("Run", BindingFlags.Public | BindingFlags.Static, null,
                    new[] { typeof(string[]), typeof(TextReader), typeof(TextWriter), typeof(TextWriter) }, null);
                if (entry == null || entry.ReturnType != typeof(int))
                    throw new MissingMethodException(EntryTypeName, "Run");
                return (int)entry.Invoke(null, new object[] { args, stdin, stdout, stderr });
            }
            catch (Exception e)
            {
                if (e is TargetInvocationException && e.InnerException != null)
                    e = e.InnerException;
                stderr.WriteLine("[Worker.V21.Host] FATAL " + e);
                return 3;
            }
            finally
            {
                try { stdout.Flush(); } catch (IOException) { }
            }
        }

        /// <summary><c>%TIA_PUBLICAPI_V21%</c> first, else the directory of the registered Base assembly.</summary>
        private static string FindPublicApiDir()
        {
            var env = Environment.GetEnvironmentVariable(EnvOverride);
            if (!string.IsNullOrWhiteSpace(env) && Directory.Exists(env))
                return Path.GetFullPath(env);
            try
            {
                using (var hklm = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64))
                using (var key = hklm.OpenSubKey(RegistryPath))
                {
                    if (key?.GetValue(RegistryValue) is string baseDll && File.Exists(baseDll))
                        return Path.GetDirectoryName(baseDll);
                }
            }
            catch (Exception e) when (e is System.Security.SecurityException || e is UnauthorizedAccessException || e is IOException)
            {
                // Fall through: reported as "not found".
            }
            return null;
        }

        /// <summary>Siemens.* from the PublicAPI folder; anything else (e.g. Newtonsoft.Json) from the host folder.</summary>
        private static Assembly Resolve(object sender, ResolveEventArgs e)
        {
            var name = new AssemblyName(e.Name).Name;
            var dir = name.StartsWith("Siemens.", StringComparison.Ordinal) ? _apiDir : _baseDir;
            if (dir == null)
                return null;
            var path = Path.Combine(dir, name + ".dll");
            return File.Exists(path) ? Assembly.LoadFrom(path) : null;
        }
    }
}
