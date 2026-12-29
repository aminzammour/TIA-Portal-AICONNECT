using System;
using System.IO;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Entry point called by the host exe via reflection (ADR-0003). The signature is a contract with every
    /// host build: <c>public static int Run(string[], TextReader, TextWriter, TextWriter)</c>. Never change it.
    /// </summary>
    public static class Entry
    {
        public static int Run(string[] args, TextReader stdin, TextWriter stdout, TextWriter stderr)
        {
            var log = new WorkerLog(stderr, WorkerInfo.WorkerName);
            try
            {
                log.Info("starting " + WorkerInfo.WorkerName + " handlers " + WorkerInfo.HandlersVersion +
                         ", host " + (WorkerInfo.HostVersion ?? "(none)") +
                         ", PublicAPI " + (WorkerInfo.PublicApiDir ?? "(not found)"));
                // Before anything can launch TIA Portal: a TIA that inherits our stdio pipes and outlives us
                // would keep them open (T3 run 20261208-121419-t3c). Here, not in the host: its hash must not change.
                StdHandleInheritance.Disable(log);
                var session = new SessionState(log);
                var dispatcher = new Dispatcher
                {
                    // Same gate as the fake worker: nothing but hello/shutdown before a successful worker.hello.
                    Gate = method =>
                    {
                        if (!session.HelloDone && method != "worker.hello" && method != JsonRpcLoop.ShutdownMethod)
                            throw WorkerException.InvalidRequest("`" + method + "` before `worker.hello`");
                    },
                };
                var guard = new Guard(dispatcher, session);
                WorkerHandlers.Register(dispatcher, session);
                SessionHandlers.Register(guard, session);
                ProjectHandlers.Register(guard, session);
                BlockHandlers.Register(guard, session);
                TagHandlers.Register(guard, session);
                ObjectHandlers.Register(guard, session);
                TagWriteHandlers.Register(guard, session);
                TagFileHandlers.Register(guard, session);
                XrefHandlers.Register(guard, session);
                BlockWriteHandlers.Register(guard, session);
                ProjectWriteHandlers.Register(guard, session);
                HwHandlers.Register(guard, session);
                OnlineHandlers.Register(guard, session);
                ObjectWriteHandlers.Register(guard, session);
                LibraryHandlers.Register(guard, session);
                UiHandlers.Register(guard, session);
                var loop = new JsonRpcLoop(stdin, stdout, log, dispatcher)
                {
                    // ADR-0027 amendment 2026-12-10: stdin closed without worker.shutdown (the server was killed,
                    // e.g. a client restarting its MCP servers): a TIA Portal launched WITH user interface is released
                    // from the kill-on-close job and left running; without this, the job would end it with the worker.
                    OnEndOfInput = () =>
                    {
                        var kept = session.KeepUiOpen();
                        if (kept != null)
                            log.Info("stdin closed without worker.shutdown: TIA Portal pid " + (kept.TiaPid?.ToString() ?? "?") +
                                     " (user interface) left running" +
                                     (kept.UnsavedUnknown ? " (unsaved changes unknown)" : kept.UnsavedChanges ? " with unsaved changes" : ""));
                    },
                };
                var rc = loop.Run();
                // Also after EOF without worker.shutdown: owned PLCSIM instances off, runtime API shut down.
                OnlineHandlers.ShutdownSim(log);
                return rc;
            }
            catch (Exception e)
            {
                log.Incident("entry", e);
                return 3;
            }
        }
    }
}
