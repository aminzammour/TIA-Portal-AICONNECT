using System;
using System.Collections.Generic;
using Newtonsoft.Json.Linq;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;

namespace Tia.Worker.SimHost
{
    /// <summary>What the helper owns: the instances it registered and the network mode to restore.</summary>
    internal sealed class SimState
    {
        /// <summary>Instances registered by this helper (= by its worker session).</summary>
        public readonly HashSet<string> Owned = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        /// <summary>The global ENetworkMode (as int) found before this helper switched it, or null if never switched.</summary>
        public int? OriginalNetworkMode;
    }

    /// <summary>
    /// sim.* in the helper. No PLCSIM API type appears in this class (its fields and signatures load without the API);
    /// every API call is in <see cref="SimApiCalls"/>, JIT-compiled only after <see cref="SimApi.IsAvailable"/>.
    /// Calls are serialized by the JSON-RPC loop (one at a time) and additionally by a lock (shutdown path).
    /// </summary>
    internal sealed class SimHostService
    {
        private readonly WorkerLog _log;
        private readonly object _lock = new object();
        private readonly SimState _state = new SimState();
        private bool _loaded;
        private bool _shutDown;

        public SimHostService(WorkerLog log)
        {
            _log = log;
        }

        private void Require()
        {
            if (!SimApi.IsAvailable)
                throw new WorkerException(TiaCodes.UnsupportedOnVersion, SimApi.UnavailableReason,
                    "install S7-PLCSIM Advanced " + SimApi.ApiVersion + " (capability plcsim_adv)");
            if (_shutDown)
                throw new WorkerException(TiaCodes.Internal, "the PLCSIM helper is shutting down");
            _loaded = true;
        }

        public SimStatusResult Status()
        {
            if (!SimApi.IsAvailable)
                return new SimStatusResult { Available = false, Reason = SimApi.UnavailableReason };
            lock (_lock)
            {
                Require();
#if PLCSIM_ADV_API
                return SimApiCalls.Status(_state);
#else
                throw new InvalidOperationException("unreachable");
#endif
            }
        }

        public SimStartResult Start(SimStartParams p)
        {
            lock (_lock)
            {
                Require();
#if PLCSIM_ADV_API
                return SimApiCalls.Start(p, _state, _log);
#else
                throw new InvalidOperationException("unreachable");
#endif
            }
        }

        public bool Stop(SimStopParams p)
        {
            lock (_lock)
            {
                Require();
                if (!_state.Owned.Contains(p.Instance))
                    throw WorkerException.Validation("PLCSIM instance `" + p.Instance + "` was not started by this worker",
                        "tia-mcp only stops instances it registered itself (sim.start); stop others in PLCSIM Advanced",
                        new JObject { ["instance"] = p.Instance });
#if PLCSIM_ADV_API
                var stopped = SimApiCalls.Stop(p, _state);
                if (!p.DryRun && _state.Owned.Count == 0)
                    SimApiCalls.RestoreNetworkMode(_state, _log);
                return stopped;
#else
                throw new InvalidOperationException("unreachable");
#endif
            }
        }

        public SimReadTagsResult ReadTags(SimReadTagsParams p)
        {
            lock (_lock)
            {
                Require();
#if PLCSIM_ADV_API
                return SimApiCalls.Read(p);
#else
                throw new InvalidOperationException("unreachable");
#endif
            }
        }

        public SimWriteTagsResult WriteTags(SimWriteTagsParams p)
        {
            lock (_lock)
            {
                Require();
#if PLCSIM_ADV_API
                return SimApiCalls.Write(p);
#else
                throw new InvalidOperationException("unreachable");
#endif
            }
        }

        /// <summary>Owned instances off and unregistered, network mode restored, runtime API shut down. Idempotent, never throws.</summary>
        public void Shutdown()
        {
            lock (_lock)
            {
                if (_shutDown)
                    return;
                _shutDown = true;
                if (!_loaded)
                {
                    _log.Info("shutdown: the PLCSIM runtime API was never used");
                    return;
                }
#if PLCSIM_ADV_API
                try
                {
                    SimApiCalls.Shutdown(_state, _log);
                }
                catch (Exception e)
                {
                    _log.Warn("PLCSIM Advanced shutdown failed: " + e.Message);
                }
#endif
                _state.Owned.Clear();
            }
        }
    }
}
