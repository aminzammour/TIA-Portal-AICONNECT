using System;
using System.IO;
using System.Text;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;

namespace Tia.Worker.SimHost
{
    /// <summary>
    /// Worker.V21.SimHost.exe - the PLCSIM Advanced helper of Worker.V21 (docs/worker-protocol.md section 6.3.1).
    /// Started on demand by the worker (one helper per worker process, tied to it by a kill-on-close job object), it is
    /// the only process of tia-mcp that loads the PLCSIM Advanced runtime API. It never loads Siemens.Engineering:
    /// registering and powering on an instance in the process that also hosts Openness made the instance shut down at
    /// the next Openness call (verified 2026-12-08, docs/verified-facts.md M5).
    /// <para>
    /// Protocol: the worker's line-delimited JSON-RPC 2.0 (same loop and error objects, <see cref="JsonRpcLoop"/>) with
    /// the methods sim.status, sim.start, sim.stop, sim.read_tags, sim.write_tags and worker.shutdown. stdout carries
    /// responses only; stderr is the log (forwarded by the worker into its own log).
    /// </para>
    /// <para>
    /// On worker.shutdown and on EOF of stdin it powers off and unregisters exactly the instances it registered,
    /// restores the global PLCSIM network mode if it changed it, and calls SimulationRuntimeManager.Shutdown().
    /// </para>
    /// </summary>
    internal static class Program
    {
        public const string Name = "Worker.V21.SimHost";

        private static int Main(string[] args)
        {
            var utf8 = new UTF8Encoding(false);
            var stdin = new StreamReader(Console.OpenStandardInput(), utf8, false, 1 << 16);
            var stdout = new StreamWriter(Console.OpenStandardOutput(), utf8, 1 << 16) { AutoFlush = false, NewLine = "\n" };
            var stderr = new StreamWriter(Console.OpenStandardError(), utf8) { AutoFlush = true, NewLine = "\n" };
            var log = new WorkerLog(stderr, Name);
            // Before any method that touches PLCSIM API types is JIT-compiled.
            SimApi.InstallResolver();
            var service = new SimHostService(log);
            try
            {
                log.Info("starting " + Name + " (PLCSIM Advanced API " + SimApi.ApiVersion + ", available " + SimApi.IsAvailable + ")");
                var dispatcher = new Dispatcher();
                dispatcher.Register<EmptyParams, SimStatusResult>("sim.status", (p, ctx) => service.Status());
                dispatcher.Register<SimStartParams, SimStartResult>("sim.start", (p, ctx) => service.Start(p));
                dispatcher.Register<SimStopParams, ChangedResult>("sim.stop", (p, ctx) => new ChangedResult { Changed = service.Stop(p) });
                dispatcher.Register<SimReadTagsParams, SimReadTagsResult>("sim.read_tags", (p, ctx) => service.ReadTags(p));
                dispatcher.Register<SimWriteTagsParams, SimWriteTagsResult>("sim.write_tags", (p, ctx) => service.WriteTags(p));
                // Cleanup BEFORE the reply: the worker waits for it, so owned instances are gone when it returns.
                dispatcher.Register<EmptyParams, EmptyResult>(JsonRpcLoop.ShutdownMethod, (p, ctx) =>
                {
                    service.Shutdown();
                    return new EmptyResult();
                });
                return new JsonRpcLoop(stdin, stdout, log, dispatcher).Run();
            }
            catch (Exception e)
            {
                log.Incident("simhost", e);
                return 3;
            }
            finally
            {
                // EOF without worker.shutdown (worker crashed or closed the pipe): same cleanup. Idempotent.
                service.Shutdown();
                try { stdout.Flush(); } catch (IOException) { }
            }
        }
    }
}
