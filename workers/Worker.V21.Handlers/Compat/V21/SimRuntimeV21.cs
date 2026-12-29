#if TIA_V21
using System;
using Tia.Worker.Common;

// V21 implementation of ISimRuntime (docs/worker-protocol.md sections 6.3 and 6.3.1). The PLCSIM Advanced V8.0 runtime
// API is used ONLY by the helper process Worker.V21.SimHost.exe (workers/Worker.V21.SimHost): with the API in the same
// process as Siemens.Engineering, a powered-on instance shut down at the next Openness call (verified 2026-12-08,
// docs/verified-facts.md M5). This class forwards sim.* to the helper over JSON-RPC lines and maps nothing itself: the
// helper answers with the worker's own error objects (TIA_DIALOG_BLOCKED, NOT_FOUND, TIMEOUT, VALIDATION_FAILED...).
// The helper owns the instances it registers (one helper per worker = per session) and the network mode switch.
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class SimRuntimeV21 : ISimRuntime
    {
        public static readonly SimRuntimeV21 Instance = new SimRuntimeV21();

        private static readonly TimeSpan CallTimeout = TimeSpan.FromSeconds(90);

        /// <summary>PowerOff (60 s) + unregister + network mode restore.</summary>
        private static readonly TimeSpan StopTimeout = TimeSpan.FromSeconds(180);

        /// <summary>Every owned instance off (60 s each) + restore + runtime shutdown.</summary>
        private static readonly TimeSpan ShutdownTimeout = TimeSpan.FromSeconds(240);

        private readonly object _lock = new object();
        private WorkerLog _log;
        private SimHostClient _client;

        public bool IsAvailable => SimApi.IsAvailable;

        public string UnavailableReason => SimApi.UnavailableReason;

        public void Attach(WorkerLog log)
        {
            lock (_lock)
                _log = _log ?? log;
        }

        private SimHostClient Client()
        {
            if (!IsAvailable)
                throw new WorkerException(TiaCodes.UnsupportedOnVersion, UnavailableReason,
                    "install S7-PLCSIM Advanced " + SimApi.ApiVersion + " (capability plcsim_adv)");
            lock (_lock)
            {
                if (_client == null)
                    _client = new SimHostClient(SimApi.HelperPath, _log ?? new WorkerLog(Console.Error, WorkerInfo.WorkerName));
                SimApi.Used = true;
                return _client;
            }
        }

        public SimStatusResult Status()
        {
            if (!IsAvailable)
                return new SimStatusResult { Available = false, Reason = UnavailableReason };
            return Client().Call<SimStatusResult>("sim.status", new EmptyParams(), CallTimeout);
        }

        /// <summary>PowerOn timeout + registration, license dialog detection and IP setting.</summary>
        public SimStartResult Start(SimStartParams p) =>
            Client().Call<SimStartResult>("sim.start", p, TimeSpan.FromMilliseconds(p.EffectiveTimeoutMs) + CallTimeout);

        public bool Stop(SimStopParams p) => Client().Call<ChangedResult>("sim.stop", p, StopTimeout).Changed;

        public SimReadTagsResult ReadTags(SimReadTagsParams p) => Client().Call<SimReadTagsResult>("sim.read_tags", p, CallTimeout);

        public SimWriteTagsResult WriteTags(SimWriteTagsParams p) => Client().Call<SimWriteTagsResult>("sim.write_tags", p, CallTimeout);

        public void Shutdown(WorkerLog log)
        {
            SimHostClient c;
            lock (_lock)
                c = _client;
            c?.Shutdown(ShutdownTimeout);
        }
    }
}
#endif
