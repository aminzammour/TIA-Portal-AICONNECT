using System;
using System.Diagnostics;
using System.IO;

namespace Tia.Worker.Handlers
{
    /// <summary>Identity of this worker build. Version-specific values come from the TIA_Vxx compile symbol.</summary>
    internal static class WorkerInfo
    {
#if TIA_V21
        public const string TiaVersion = "V21";
        public const string WorkerName = "Worker.V21";
#elif TIA_V20
        public const string TiaVersion = "V20";
        public const string WorkerName = "Worker.V20";
#elif TIA_V19
        public const string TiaVersion = "V19";
        public const string WorkerName = "Worker.V19";
#else
#error Define exactly one of TIA_V21, TIA_V20, TIA_V19.
#endif

        /// <summary>Handlers version (reported as <c>worker_version</c>).</summary>
        public const string HandlersVersion = "0.1.0";

        /// <summary>Set by the host via AppDomain data (ADR-0003); null when run without the host.</summary>
        public static string HostVersion => AppDomain.CurrentDomain.GetData("tia-mcp.host_version") as string;

        /// <summary>The Openness PublicAPI folder the host resolved, or null.</summary>
        public static string PublicApiDir
        {
            get
            {
                var d = AppDomain.CurrentDomain.GetData("tia-mcp.publicapi_dir") as string;
                return string.IsNullOrEmpty(d) ? null : d;
            }
        }

        /// <summary>
        /// File version of Siemens.Engineering.Base.dll (e.g. 2100.0.121.1), read from the file without loading
        /// any Siemens type; null if the PublicAPI folder is unknown.
        /// </summary>
        public static string TiaBuild()
        {
            var dir = PublicApiDir;
            if (dir == null)
                return null;
            var path = Path.Combine(dir, "Siemens.Engineering.Base.dll");
            if (!File.Exists(path))
                return null;
            try { return FileVersionInfo.GetVersionInfo(path).FileVersion; }
            catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { return null; }
        }
    }
}
