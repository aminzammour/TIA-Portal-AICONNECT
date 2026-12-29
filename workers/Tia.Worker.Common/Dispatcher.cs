using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    /// <summary>Per-request context handed to a handler (always on the Openness thread).</summary>
    public sealed class RequestContext
    {
        private readonly Action<ProgressParams> _progress;

        internal RequestContext(ulong id, string method, CancellationToken token, Action<ProgressParams> progress)
        {
            Id = id;
            Method = method;
            Token = token;
            _progress = progress;
        }

        public ulong Id { get; }

        /// <summary>The request whose handler runs on this thread (null outside a handler): lets deep code such as the
        /// password dialog of ADR-0023 emit progress without threading the context through every Compat signature.</summary>
        [ThreadStatic] private static RequestContext _current;

        public static RequestContext Current { get => _current; internal set => _current = value; }
        public string Method { get; }

        /// <summary>Signalled by <c>$/cancel</c>; long handlers should check it between Openness calls.</summary>
        public CancellationToken Token { get; }

        /// <summary>Emits a <c>$/progress</c> notification for this request.</summary>
        public void Progress(string message, double? fraction = null) =>
            _progress(new ProgressParams { Id = Id, Message = message, Fraction = fraction });
    }

    /// <summary>
    /// Method table: <c>"domain.action"</c> -> typed handler. Params are bound strictly (unknown members and
    /// missing required members are <c>-32602 VALIDATION_FAILED</c>, matching serde's deny_unknown_fields).
    /// </summary>
    public sealed class Dispatcher
    {
        private sealed class Entry
        {
            public Func<JToken, RequestContext, object> Invoke;
        }

        /// <summary>Serializer for params: strict.</summary>
        public static readonly JsonSerializer ParamsSerializer = JsonSerializer.Create(new JsonSerializerSettings
        {
            MissingMemberHandling = MissingMemberHandling.Error,
            NullValueHandling = NullValueHandling.Include,
            DateParseHandling = DateParseHandling.None,
            FloatParseHandling = FloatParseHandling.Double,
        });

        /// <summary>Serializer for results: optional members omitted per DTO attributes.</summary>
        public static readonly JsonSerializer ResultSerializer = JsonSerializer.Create(new JsonSerializerSettings
        {
            Formatting = Formatting.None,
            DateParseHandling = DateParseHandling.None,
        });

        private readonly Dictionary<string, Entry> _table = new Dictionary<string, Entry>(StringComparer.Ordinal);

        /// <summary>Registers a handler; throws on duplicates.</summary>
        public Dispatcher Register<TParams, TResult>(string method, Func<TParams, RequestContext, TResult> handler)
            where TParams : class, new()
        {
            if (_table.ContainsKey(method))
                throw new InvalidOperationException("duplicate handler " + method);
            _table[method] = new Entry
            {
                Invoke = (raw, ctx) => handler(BindParams<TParams>(raw), ctx),
            };
            return this;
        }

        public bool Has(string method) => _table.ContainsKey(method);

        public IEnumerable<string> Methods => _table.Keys.OrderBy(k => k, StringComparer.Ordinal);

        /// <summary>
        /// Called after the method lookup and before params are bound (same order as the fake worker: unknown
        /// method, then gate, then params). Throws to reject the request (e.g. the <c>worker.hello</c> gate).
        /// </summary>
        public Action<string> Gate { get; set; }

        /// <summary>Runs the handler and returns the JSON result. Throws <see cref="WorkerException"/> for failures.</summary>
        public JToken Invoke(string method, JToken rawParams, RequestContext ctx)
        {
            if (!_table.TryGetValue(method, out var entry))
                throw WorkerException.MethodNotFound(method);
            Gate?.Invoke(method);
            var previous = RequestContext.Current;
            RequestContext.Current = ctx;
            object result;
            try { result = entry.Invoke(rawParams, ctx); }
            finally { RequestContext.Current = previous; }
            return result == null ? new JObject() : JToken.FromObject(result, ResultSerializer);
        }

        private static T BindParams<T>(JToken raw) where T : class, new()
        {
            // JSON-RPC allows omitting params; the protocol always uses an object.
            if (raw == null || raw.Type == JTokenType.Null || raw.Type == JTokenType.Undefined)
                raw = new JObject();
            if (raw.Type != JTokenType.Object)
                throw WorkerException.InvalidParams("params must be an object");
            T bound;
            try
            {
                using (var reader = raw.CreateReader())
                    bound = ParamsSerializer.Deserialize<T>(reader) ?? new T();
            }
            catch (Exception e) when (e is JsonException || e is OverflowException || e is FormatException ||
                                      e is InvalidCastException || e is ArgumentException)
            {
                throw WorkerException.InvalidParams("invalid params: " + e.Message);
            }
            (bound as IValidatedParams)?.Validate();
            return bound;
        }
    }
}
