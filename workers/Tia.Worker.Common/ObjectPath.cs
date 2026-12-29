using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using Newtonsoft.Json;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Stable object path (docs/worker-protocol.md section 4): <c>/</c>-separated, non-empty segments; a literal
    /// <c>/</c> or <c>\</c> inside a name is escaped as <c>\/</c> / <c>\\</c>. Mirrors <c>tia_protocol::ObjectPath</c>
    /// (same parse errors, same display form). Invalid paths in params are <c>-32602 VALIDATION_FAILED</c>.
    /// </summary>
    [JsonConverter(typeof(ObjectPathJsonConverter))]
    public sealed class ObjectPath : IEquatable<ObjectPath>
    {
        private readonly string[] _segments;

        private ObjectPath(string[] segments)
        {
            _segments = segments;
        }

        public IReadOnlyList<string> Segments => _segments;

        public int Count => _segments.Length;

        /// <summary>Last segment (raw, unescaped).</summary>
        public string Name => _segments[_segments.Length - 1];

        /// <summary>Parses the escaped form; throws <see cref="FormatException"/> with the tia-protocol messages.</summary>
        public static ObjectPath Parse(string s)
        {
            if (string.IsNullOrEmpty(s))
                throw new FormatException("path is empty");
            var segments = new List<string>();
            var cur = new StringBuilder();
            for (var i = 0; i < s.Length; i++)
            {
                var c = s[i];
                if (c == '\\')
                {
                    if (i + 1 >= s.Length)
                        throw new FormatException("path ends with an unescaped backslash");
                    var e = s[++i];
                    if (e != '\\' && e != '/')
                        throw new FormatException("invalid escape `\\" + e + "` at byte " + Encoding.UTF8.GetByteCount(s.Substring(0, i - 1)) +
                                                  " (only `\\/` and `\\\\` are allowed)");
                    cur.Append(e);
                }
                else if (c == '/')
                {
                    if (cur.Length == 0)
                        throw new FormatException("path has an empty segment at index " + segments.Count);
                    segments.Add(cur.ToString());
                    cur.Clear();
                }
                else
                {
                    cur.Append(c);
                }
            }
            if (cur.Length == 0)
                throw new FormatException("path has an empty segment at index " + segments.Count);
            segments.Add(cur.ToString());
            return new ObjectPath(segments.ToArray());
        }

        public static ObjectPath FromSegments(params string[] segments)
        {
            if (segments == null || segments.Length == 0)
                throw new ArgumentException("path is empty");
            for (var i = 0; i < segments.Length; i++)
                if (string.IsNullOrEmpty(segments[i]))
                    throw new ArgumentException("path has an empty segment at index " + i);
            return new ObjectPath((string[])segments.Clone());
        }

        /// <summary>Appends one raw segment (never empty: Openness names are non-empty).</summary>
        public ObjectPath Join(string name)
        {
            if (string.IsNullOrEmpty(name))
                throw new ArgumentException("path has an empty segment at index " + _segments.Length);
            var s = new string[_segments.Length + 1];
            Array.Copy(_segments, s, _segments.Length);
            s[_segments.Length] = name;
            return new ObjectPath(s);
        }

        public bool StartsWith(ObjectPath ancestor) =>
            ancestor._segments.Length <= _segments.Length &&
            ancestor._segments.Select((x, i) => string.Equals(x, _segments[i], StringComparison.Ordinal)).All(b => b);

        public static string EscapeSegment(string raw)
        {
            var sb = new StringBuilder(raw.Length + 4);
            foreach (var c in raw)
            {
                if (c == '\\' || c == '/')
                    sb.Append('\\');
                sb.Append(c);
            }
            return sb.ToString();
        }

        public override string ToString() => string.Join("/", _segments.Select(EscapeSegment));

        public bool Equals(ObjectPath other) =>
            other != null && other._segments.Length == _segments.Length &&
            _segments.Select((x, i) => string.Equals(x, other._segments[i], StringComparison.Ordinal)).All(b => b);

        public override bool Equals(object obj) => Equals(obj as ObjectPath);

        public override int GetHashCode() => StringComparer.Ordinal.GetHashCode(ToString());
    }

    /// <summary>Reads/writes <see cref="ObjectPath"/> as its escaped string; parse failures become JSON errors (-32602).</summary>
    public sealed class ObjectPathJsonConverter : JsonConverter
    {
        public override bool CanConvert(Type objectType) => objectType == typeof(ObjectPath);

        public override object ReadJson(JsonReader reader, Type objectType, object existingValue, JsonSerializer serializer)
        {
            if (reader.TokenType == JsonToken.Null)
                return null;
            if (reader.TokenType != JsonToken.String)
                throw new JsonSerializationException("path must be a string");
            try
            {
                return ObjectPath.Parse((string)reader.Value);
            }
            catch (FormatException e)
            {
                throw new JsonSerializationException("invalid path `" + reader.Value + "`: " + e.Message);
            }
        }

        public override void WriteJson(JsonWriter writer, object value, JsonSerializer serializer)
        {
            if (value == null)
                writer.WriteNull();
            else
                writer.WriteValue(value.ToString());
        }
    }

    /// <summary>
    /// Ordinal comparison by Unicode code point (= Rust's byte-wise UTF-8 <c>String</c> order). Differs from
    /// <see cref="StringComparer.Ordinal"/> only for supplementary characters vs. U+E000..U+FFFF.
    /// </summary>
    public sealed class CodePointComparer : IComparer<string>
    {
        public static readonly CodePointComparer Instance = new CodePointComparer();

        public int Compare(string x, string y)
        {
            if (ReferenceEquals(x, y)) return 0;
            if (x == null) return -1;
            if (y == null) return 1;
            int i = 0, j = 0;
            while (i < x.Length && j < y.Length)
            {
                var a = CodePoint(x, ref i);
                var b = CodePoint(y, ref j);
                if (a != b)
                    return a < b ? -1 : 1;
            }
            if (i < x.Length) return 1;
            if (j < y.Length) return -1;
            return 0;
        }

        private static int CodePoint(string s, ref int i)
        {
            var c = s[i++];
            if (char.IsHighSurrogate(c) && i < s.Length && char.IsLowSurrogate(s[i]))
                return char.ConvertToUtf32(c, s[i++]);
            return c;
        }
    }

    /// <summary>Deterministic ordering helpers (docs/worker-protocol.md section 4: sorted by path).</summary>
    public static class Sorting
    {
        /// <summary>Stable sort by the escaped path string, code-point ordinal.</summary>
        public static List<T> ByPath<T>(IEnumerable<T> items, Func<T, ObjectPath> path) =>
            items.OrderBy(x => path(x).ToString(), CodePointComparer.Instance).ToList();

        public static List<T> ByKey<T>(IEnumerable<T> items, Func<T, string> key) =>
            items.OrderBy(key, CodePointComparer.Instance).ToList();
    }
}
