using System;
using System.Collections.Generic;
using System.Linq;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Streaming selection of the listed compile messages, the same rules as <c>tia_protocol::CompileMessageSelector</c>
    /// (field log 2026-12-15: a PLC of ~1500 blocks reported 259 warnings, the list showed 250 of them and said nothing,
    /// because the first 1000 messages, info included, were kept). No Openness: T1 in Tools.SessionChecks.
    /// <list type="bullet">
    /// <item>every message is counted per severity (<c>total</c>);</item>
    /// <item>at most <c>max</c> are listed; when that is not enough for every admitted message, errors come first, then
    /// warnings, then info, each in TIA's order (the list in that order); otherwise TIA's order is kept;</item>
    /// <item>the severity filter (<c>error</c>, <c>warning</c> = errors and warnings, <c>all</c>) leaves the other
    /// messages out of the list (still counted);</item>
    /// <item><c>truncated</c>: an admitted message is missing, or nesting deeper than the reader goes was not read.</item>
    /// </list>
    /// Memory is bounded: at most <c>max</c> messages are kept per severity.
    /// </summary>
    public sealed class CompileMessageSelector
    {
        /// <summary>Default and upper bound of listed messages per result.</summary>
        public const uint MaxMessages = 1000;

        public const string FilterError = "error";
        public const string FilterWarning = "warning";
        public const string FilterAll = "all";

        private readonly uint _max;
        private readonly string _filter;
        private readonly List<KeyValuePair<long, CompileMessage>>[] _kept =
        {
            new List<KeyValuePair<long, CompileMessage>>(),
            new List<KeyValuePair<long, CompileMessage>>(),
            new List<KeyValuePair<long, CompileMessage>>(),
        };
        private readonly SeverityCounts _total = new SeverityCounts();
        private long _seq;
        private bool _depthLimited;

        /// <param name="max">clamped to 1..<see cref="MaxMessages"/>; null = the maximum.</param>
        /// <param name="filter"><c>error</c>, <c>warning</c>, <c>all</c>; null = all.</param>
        public CompileMessageSelector(uint? max = null, string filter = null)
        {
            _max = Math.Min(MaxMessages, Math.Max(1u, max ?? MaxMessages));
            _filter = string.IsNullOrEmpty(filter) ? FilterAll : filter;
            if (!IsFilter(_filter))
                throw new ArgumentException("unknown severity filter `" + filter + "`", nameof(filter));
        }

        public static bool IsFilter(string f) => f == FilterError || f == FilterWarning || f == FilterAll;

        /// <summary>Whether a message of <paramref name="severity"/> is listed under <paramref name="filter"/>.</summary>
        public static bool Admits(string filter, string severity) =>
            filter == FilterError ? severity == Severities.Error
            : filter == FilterWarning ? severity != Severities.Info
            : true;

        private static int Slot(string severity) =>
            severity == Severities.Error ? 0 : severity == Severities.Warning ? 1 : 2;

        /// <summary>One message of TIA's result, in TIA's order.</summary>
        public void Add(CompileMessage m)
        {
            _total.Add(m.Severity, 1);
            _seq++;
            if (!Admits(_filter, m.Severity))
                return;
            var bucket = _kept[Slot(m.Severity)];
            if (bucket.Count < _max)
                bucket.Add(new KeyValuePair<long, CompileMessage>(_seq, m));
        }

        /// <summary>Messages that exist but are not passed to <see cref="Add"/> (left out of a merged partial result).</summary>
        public void AddUnlisted(string severity, uint n) => _total.Add(severity, n);

        /// <summary>Nesting deeper than the reader goes was not looked at.</summary>
        public void MarkDepthLimited() => _depthLimited = true;

        /// <summary>The listed messages and their listing.</summary>
        public List<CompileMessage> Finish(out CompileListing listing)
        {
            var severities = new[] { Severities.Error, Severities.Warning, Severities.Info };
            long admitted = severities.Where(s => Admits(_filter, s)).Sum(s => (long)_total.Get(s));
            var all = _kept[0].Concat(_kept[1]).Concat(_kept[2]);
            var messages = admitted <= _max
                ? all.OrderBy(x => x.Key).Select(x => x.Value).ToList()
                : all.Take((int)_max).Select(x => x.Value).ToList();
            var listed = new SeverityCounts();
            foreach (var m in messages)
                listed.Add(m.Severity, 1);
            var omitted = severities.Any(s => Admits(_filter, s) && listed.Get(s) < _total.Get(s));
            listing = new CompileListing
            {
                Truncated = omitted || _depthLimited,
                Max = _max,
                Filter = _filter,
                Listed = listed,
                Total = _total,
                DepthLimited = _depthLimited,
            };
            return messages;
        }
    }
}
