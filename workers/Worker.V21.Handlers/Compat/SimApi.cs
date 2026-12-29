using System;
using System.IO;
using System.Reflection;

namespace Tia.Worker.Handlers.Compat
{
    /// <summary>
    /// Where the PLCSIM Advanced runtime API assembly of this worker's TIA version lives, and where its helper process
    /// lives. Shared by the handlers DLL and the PLCSIM helper exe (Worker.V21.SimHost, docs/worker-protocol.md 6.3.1).
    /// No Siemens type is referenced here, so capability checks never load the API.
    /// <para>
    /// Only the helper process ever loads the runtime API: registering / powering on an instance from the process that
    /// also hosts Siemens.Engineering made the instance shut down at the next Openness call (verified 2026-12-08,
    /// docs/verified-facts.md M5). The handlers talk to the helper over JSON-RPC lines (<see cref="SimHostClient"/>).
    /// </para>
    /// </summary>
    internal static class SimApi
    {
#if TIA_V21
        /// <summary>PLCSIM Advanced V8.0 runtime API (the one that pairs with TIA Portal V21).</summary>
        public const string ApiVersion = "8.0";

        /// <summary>The helper exe, next to Worker.V21.exe.</summary>
        public const string HelperExeName = "Worker.V21.SimHost.exe";
#endif
        public const string AssemblyName = "Siemens.Simatic.Simulation.Runtime.Api.x64";

        private static int _installed;

#if !SIMHOST
        /// <summary>Set once a sim call started the helper (then worker shutdown must shut the helper down).</summary>
        public static volatile bool Used;
#endif

        public static string ApiDirectory =>
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonProgramFilesX86),
                "Siemens", "PLCSIMADV", "API", ApiVersion);

        public static string AssemblyPath => Path.Combine(ApiDirectory, AssemblyName + ".dll");

        /// <summary>The helper exe path: same folder as the running host exe.</summary>
        public static string HelperPath => Path.Combine(AppDomain.CurrentDomain.BaseDirectory, HelperExeName);

        /// <summary>True if the runtime API assembly is installed.</summary>
        public static bool ApiInstalled
        {
            get
            {
                try { return File.Exists(AssemblyPath); }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { return false; }
            }
        }

        /// <summary>
        /// In the helper: built with PLCSIM_ADV_API and the API is installed. In the handlers: the API is installed and
        /// the helper exe is next to the host.
        /// </summary>
        public static bool IsAvailable
        {
            get
            {
#if SIMHOST
#if PLCSIM_ADV_API
                return ApiInstalled;
#else
                return false;
#endif
#else
                try { return ApiInstalled && File.Exists(HelperPath); }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { return false; }
#endif
            }
        }

        public static string UnavailableReason
        {
            get
            {
#if SIMHOST && !PLCSIM_ADV_API
                return "PLCSIM Advanced runtime API not found: the PLCSIM helper was built without it (" + AssemblyName + " " + ApiVersion + ")";
#else
                if (!ApiInstalled)
                    return "PLCSIM Advanced runtime API not found: " + AssemblyPath;
#if SIMHOST
                return "PLCSIM Advanced runtime API not usable";
#else
                return "PLCSIM helper not found: " + HelperPath + " (install it with scripts/install-worker.ps1)";
#endif
#endif
            }
        }

        /// <summary>Installs the resolver once (before any method that touches API types is JIT-compiled). Helper only.</summary>
        public static void InstallResolver()
        {
            if (System.Threading.Interlocked.Exchange(ref _installed, 1) == 0)
                AppDomain.CurrentDomain.AssemblyResolve += Resolve;
        }

        private static Assembly Resolve(object sender, ResolveEventArgs e)
        {
            if (!string.Equals(new AssemblyName(e.Name).Name, AssemblyName, StringComparison.OrdinalIgnoreCase))
                return null;
            var path = AssemblyPath;
            return File.Exists(path) ? Assembly.LoadFrom(path) : null;
        }
    }
}
