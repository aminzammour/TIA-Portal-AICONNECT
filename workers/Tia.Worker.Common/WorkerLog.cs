using System;
using System.Globalization;
using System.IO;
using System.Threading;

namespace Tia.Worker.Common
{
    /// <summary>
    /// stderr logger (docs/worker-protocol.md: stderr is logs only, never parsed for results).
    /// Stack traces go here, tagged with an incident id that is also returned in <c>details.incident_id</c>.
    /// </summary>
    public sealed class WorkerLog
    {
        private readonly TextWriter _err;
        private readonly string _prefix;
        private readonly object _lock = new object();
        private static int _incidentCounter;

        public WorkerLog(TextWriter stderr, string prefix)
        {
            _err = stderr ?? TextWriter.Null;
            _prefix = prefix;
        }

        public void Info(string message) => Write("INFO", message);

        public void Warn(string message) => Write("WARN", message);

        public void Error(string message) => Write("ERROR", message);

        /// <summary>Writes a line that is already formatted (the stderr log of a helper process this worker started).</summary>
        public void Forward(string line)
        {
            lock (_lock)
            {
                try
                {
                    _err.WriteLine(line);
                    _err.Flush();
                }
                catch (Exception)
                {
                    // Logging must never take the worker down.
                }
            }
        }

        /// <summary>Logs an exception with full stack trace and returns a fresh incident id.</summary>
        public string Incident(string context, Exception e)
        {
            var id = NewIncidentId();
            Write("ERROR", "incident " + id + " in " + context + ": " + e);
            return id;
        }

        /// <summary><c>inc-&lt;utc yyyyMMddHHmmss&gt;-&lt;pid&gt;-&lt;n&gt;</c>: unique per worker process and sortable.</summary>
        public static string NewIncidentId()
        {
            var n = Interlocked.Increment(ref _incidentCounter);
            return "inc-" + DateTime.UtcNow.ToString("yyyyMMddHHmmss", CultureInfo.InvariantCulture) + "-" +
                   System.Diagnostics.Process.GetCurrentProcess().Id.ToString(CultureInfo.InvariantCulture) + "-" +
                   n.ToString(CultureInfo.InvariantCulture);
        }

        private void Write(string level, string message)
        {
            var line = "[" + _prefix + "] " + DateTime.UtcNow.ToString("yyyy-MM-ddTHH:mm:ss.fffZ", CultureInfo.InvariantCulture) +
                       " " + level + " [t" + Thread.CurrentThread.ManagedThreadId.ToString(CultureInfo.InvariantCulture) + "] " + message;
            lock (_lock)
            {
                try
                {
                    _err.WriteLine(line);
                    _err.Flush();
                }
                catch (Exception)
                {
                    // Logging must never take the worker down (e.g. closed stderr pipe).
                }
            }
        }
    }
}
