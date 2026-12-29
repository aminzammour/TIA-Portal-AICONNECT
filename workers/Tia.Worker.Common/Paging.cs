using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Pagination, identical to <c>tia_protocol::page</c>: default limit 200, clamped to 1..1000; cursor is
    /// <c>c1</c> + 16 lowercase hex digits of the start offset; an invalid cursor is VALIDATION_FAILED (-32000).
    /// </summary>
    public static class Paging
    {
        public const uint DefaultLimit = 200;
        public const uint MaxLimit = 1000;
        private const string Prefix = "c1";
        private const int HexLen = 16;

        public static string EncodeCursor(ulong offset) =>
            Prefix + offset.ToString("x16", CultureInfo.InvariantCulture);

        public static ulong DecodeCursor(string cursor)
        {
            var hex = cursor != null && cursor.StartsWith(Prefix, StringComparison.Ordinal) ? cursor.Substring(Prefix.Length) : null;
            if (hex == null || hex.Length != HexLen || !hex.All(c => (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f')))
                throw new WorkerException(TiaCodes.ValidationFailed,
                    "invalid cursor `" + new string((cursor ?? "").Take(64).ToArray()) + "`");
            return ulong.Parse(hex, NumberStyles.AllowHexSpecifier, CultureInfo.InvariantCulture);
        }

        public static uint EffectiveLimit(uint? limit)
        {
            var l = limit ?? DefaultLimit;
            return l < 1 ? 1 : (l > MaxLimit ? MaxLimit : l);
        }

        /// <summary>Applies the page to an already sorted list; returns the items and the next cursor (or null).</summary>
        public static List<T> Slice<T>(IReadOnlyList<T> items, string cursor, uint? limit, out string nextCursor)
        {
            var offset = cursor == null ? 0UL : DecodeCursor(cursor);
            var start = (int)Math.Min(offset, (ulong)items.Count);
            var end = (int)Math.Min((long)start + EffectiveLimit(limit), items.Count);
            nextCursor = end < items.Count ? EncodeCursor((ulong)end) : null;
            var page = new List<T>(end - start);
            for (var i = start; i < end; i++)
                page.Add(items[i]);
            return page;
        }
    }
}
