using System;
using System.Collections.Concurrent;
using System.Threading;

namespace Tia.Worker.Common
{
    /// <summary>
    /// The single dedicated Openness thread (SPEC section 4): every request runs here, in arrival order, one at
    /// a time. Queued items can be cancelled (<c>$/cancel</c>): a cancelled item that has not started is dropped;
    /// a running item only sees its <see cref="CancellationToken"/> (Openness calls themselves cannot be aborted).
    ///
    /// Apartment: <b>MTA</b>. docs/verified-facts.md section 3 ("Threading"): Openness objects are not
    /// thread-safe; a TiaPortal created/attached on an STA thread binds all its objects to that thread; Siemens
    /// recommends MTA when multithreading; no statement that STA is required for UI or headless mode; with
    /// [STAThread] callbacks are marshalled to the main thread. We get thread affinity from this one dedicated
    /// thread anyway, and an STA thread that blocks on a queue without pumping messages risks deadlocking
    /// marshalled callbacks/events. Therefore MTA. To be confirmed by T3 in both UI and headless mode.
    /// </summary>
    public sealed class OpennessThread : IDisposable
    {
        /// <summary>One queued unit of work.</summary>
        public sealed class WorkItem
        {
            internal WorkItem(ulong? requestId, Action<CancellationToken> run, Action onDropped)
            {
                RequestId = requestId;
                Run = run;
                OnDropped = onDropped;
            }

            public ulong? RequestId { get; }
            internal Action<CancellationToken> Run { get; }
            internal Action OnDropped { get; }
            internal CancellationTokenSource Cts { get; } = new CancellationTokenSource();
        }

        private readonly BlockingCollection<WorkItem> _queue = new BlockingCollection<WorkItem>(new ConcurrentQueue<WorkItem>());
        private readonly ConcurrentDictionary<ulong, WorkItem> _pending = new ConcurrentDictionary<ulong, WorkItem>();
        private readonly Thread _thread;
        private readonly WorkerLog _log;
        private volatile bool _stopRequested;

        public OpennessThread(WorkerLog log)
        {
            _log = log;
            _thread = new Thread(Loop) { Name = "openness", IsBackground = true };
            _thread.SetApartmentState(ApartmentState.MTA);
            _thread.Start();
        }

        /// <summary>Managed thread id of the Openness thread (for assertions and logs).</summary>
        public int ManagedThreadId => _thread.ManagedThreadId;

        public bool IsCurrentThread => Thread.CurrentThread == _thread;

        /// <summary>Queues work. Returns false if the queue no longer accepts work (shutdown/EOF).</summary>
        public bool Enqueue(ulong? requestId, Action<CancellationToken> run, Action onDropped = null)
        {
            var item = new WorkItem(requestId, run, onDropped);
            if (requestId.HasValue)
                _pending[requestId.Value] = item;
            try
            {
                _queue.Add(item);
                return true;
            }
            catch (InvalidOperationException)
            {
                if (requestId.HasValue)
                    _pending.TryRemove(requestId.Value, out _);
                return false;
            }
        }

        /// <summary>Best-effort cancel: drops the item if still queued, else signals its token.</summary>
        public bool Cancel(ulong requestId)
        {
            if (!_pending.TryGetValue(requestId, out var item))
                return false;
            try { item.Cts.Cancel(); }
            catch (ObjectDisposedException) { return false; }
            return true;
        }

        /// <summary>No more work is accepted; queued work still runs unless <see cref="DropQueued"/> is called.</summary>
        public void CompleteAdding()
        {
            try { _queue.CompleteAdding(); }
            catch (ObjectDisposedException) { }
        }

        /// <summary>Stops accepting work and drops everything that has not started yet.</summary>
        public void DropQueued()
        {
            _stopRequested = true;
            CompleteAdding();
        }

        /// <summary>Waits until all accepted work has finished.</summary>
        public bool Join(TimeSpan timeout) => _thread.Join(timeout);

        private void Loop()
        {
            foreach (var item in _queue.GetConsumingEnumerable())
            {
                try
                {
                    if (_stopRequested || item.Cts.IsCancellationRequested)
                    {
                        _log.Info("dropping " + (_stopRequested ? "queued" : "cancelled queued") + " request " + Describe(item));
                        item.OnDropped?.Invoke();
                        continue;
                    }
                    item.Run(item.Cts.Token);
                }
                catch (Exception e)
                {
                    // Run delegates handle their own errors; this is a last line of defence for the thread.
                    _log.Incident("openness thread", e);
                }
                finally
                {
                    if (item.RequestId.HasValue)
                        _pending.TryRemove(item.RequestId.Value, out _);
                    item.Cts.Dispose();
                }
            }
        }

        private static string Describe(WorkItem item) =>
            item.RequestId.HasValue ? item.RequestId.Value.ToString(System.Globalization.CultureInfo.InvariantCulture) : "(notification)";

        /// <summary>Drops queued work. The queue itself is left to the GC: the thread may still be draining it.</summary>
        public void Dispose() => DropQueued();
    }
}
