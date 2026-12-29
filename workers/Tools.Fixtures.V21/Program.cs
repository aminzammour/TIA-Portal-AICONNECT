using System;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using Microsoft.Win32;

namespace Tia.Tools.Fixtures
{
    /// <summary>
    /// Tools.Fixtures.V21.exe - builds the T3 fixture project through Openness (SPEC 7.4).
    /// <code>Tools.Fixtures.V21.exe --out &lt;dir&gt; --spec tests/fixtures/sample.v21.json [--ui] [--pid-file &lt;file&gt;]</code>
    /// Exit codes: 0 ok, 1 any other error, 2 Openness approval / security exception (user group, firewall prompt).
    /// This class references no Siemens type: the AssemblyResolve handler must be installed before any type that
    /// touches Openness is loaded (docs/verified-facts.md section 1), so the builder runs behind a no-inlining call.
    /// </summary>
    internal static class Program
    {
        public const string ToolVersion = "0.1.0";

        private const string EnvOverride = "TIA_PUBLICAPI_V21";
        private const string RegistryPath = @"SOFTWARE\Siemens\Automation\Openness\21.0\PublicAPI\21.0.0.0\net48";
        private const string RegistryValue = "Siemens.Engineering.Base";

        private static string _apiDir;
        private static string _baseDir;

        private static int Main(string[] args)
        {
            Options opts;
            try
            {
                opts = Options.Parse(args);
            }
            catch (ArgumentException e)
            {
                Console.Error.WriteLine("error: " + e.Message);
                Console.Error.WriteLine(Options.Usage);
                return 1;
            }
            if (opts.Help)
            {
                Console.Out.WriteLine(Options.Usage);
                return 0;
            }

            _baseDir = AppDomain.CurrentDomain.BaseDirectory;
            _apiDir = FindPublicApiDir();
            if (_apiDir == null)
            {
                Console.Error.WriteLine("error: TIA Portal V21 Openness PublicAPI not found (registry " + RegistryPath +
                                        " or %" + EnvOverride + "%)");
                return 1;
            }
            AppDomain.CurrentDomain.AssemblyResolve += Resolve;
            try
            {
                return RunBuilder(opts);
            }
            catch (Exception e)
            {
                if (e is TargetInvocationException && e.InnerException != null)
                    e = e.InnerException;
                if (e is FixtureException)
                {
                    Console.Error.WriteLine("error: " + e.Message);
                    return 1;
                }
                if (IsSecurityException(e))
                {
                    Console.Error.WriteLine("error: Openness access denied: " + e.Message);
                    Console.Error.WriteLine("hint: the user must be in the local group \"Siemens TIA Openness\" in THIS logon session " +
                                            "(log off and on after being added), and the Openness firewall prompt for " +
                                            "Tools.Fixtures.V21.exe must be answered with \"Yes\" or \"Yes to all\".");
                    return 2;
                }
                Console.Error.WriteLine("error: " + e.GetType().FullName + ": " + e.Message);
                Console.Error.WriteLine(e.ToString());
                return 1;
            }
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static int RunBuilder(Options opts) => FixtureBuilder.Run(opts, Console.Out, Console.Error);

        /// <summary>True if the exception (or an inner one) is Siemens.Engineering.EngineeringSecurityException
        /// (matched by name so this class does not load the Openness assembly).</summary>
        internal static bool IsSecurityException(Exception e)
        {
            for (var x = e; x != null; x = x.InnerException)
                for (var t = x.GetType(); t != null; t = t.BaseType)
                    if (t.FullName == "Siemens.Engineering.EngineeringSecurityException")
                        return true;
            return false;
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

        /// <summary>Siemens.* from the PublicAPI folder; anything else (e.g. Newtonsoft.Json) from the tool folder.</summary>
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

    /// <summary>Command line options.</summary>
    internal sealed class Options
    {
        public const string Usage =
            "usage: Tools.Fixtures.V21.exe --out <dir> --spec <sample.v21.json> [--ui] [--pid-file <file>]\n" +
            "  --out       folder that receives the project folder and fixtures.manifest.json (project folder must not exist)\n" +
            "  --spec      fixture spec (tests/fixtures/sample.v21.json); source paths are relative to it\n" +
            "  --ui        start TIA Portal with user interface (default: headless)\n" +
            "  --pid-file  also record the launched TIA Portal pid in this file (kill-orphans.ps1);\n" +
            "              it is always recorded in %LOCALAPPDATA%\\tia-mcp\\launched-pids.txt";

        public string OutDir;
        public string SpecPath;
        public bool Ui;
        public string PidFile;
        public bool Help;

        public static Options Parse(string[] args)
        {
            var o = new Options();
            for (var i = 0; i < args.Length; i++)
            {
                string Next()
                {
                    if (i + 1 >= args.Length)
                        throw new ArgumentException(args[i] + " needs a value");
                    return args[++i];
                }
                switch (args[i])
                {
                    case "--out": o.OutDir = Next(); break;
                    case "--spec": o.SpecPath = Next(); break;
                    case "--ui": o.Ui = true; break;
                    case "--pid-file": o.PidFile = Next(); break;
                    case "-h":
                    case "--help": o.Help = true; break;
                    default: throw new ArgumentException("unknown argument `" + args[i] + "`");
                }
            }
            if (o.Help)
                return o;
            if (string.IsNullOrWhiteSpace(o.OutDir))
                throw new ArgumentException("--out is required");
            if (string.IsNullOrWhiteSpace(o.SpecPath))
                throw new ArgumentException("--spec is required");
            o.OutDir = Path.GetFullPath(o.OutDir);
            o.SpecPath = Path.GetFullPath(o.SpecPath);
            if (o.PidFile != null)
                o.PidFile = Path.GetFullPath(o.PidFile);
            return o;
        }
    }
}
