using System.Text;
using OpenFeature.Model;

namespace Biatec.Feature.Provider;

/// <summary>Results of evaluations in memory, the least recently used dropped first.</summary>
internal sealed class EvaluationCache
{
    private const int MaxKey = 4096;
    private const int MaxDepth = 32;

    private readonly int _max;
    private readonly Dictionary<string, LinkedListNode<(string Key, object Value)>> _entries = new(StringComparer.Ordinal);
    private readonly LinkedList<(string Key, object Value)> _order = new();

    public EvaluationCache(int max)
    {
        if (max < 0) throw new ArgumentOutOfRangeException(nameof(max), "Cache.Max must be a whole number of 0 or more");
        _max = max;
    }

    /// <summary>What an evaluation is kept under, or null if it cannot be kept.</summary>
    public static string? Key(long generation, string type, string flagKey, EvaluationContext context)
    {
        var text = new StringBuilder();
        return Canonical(text, context.AsDictionary(), 1)
            ? string.Concat(generation.ToString(System.Globalization.CultureInfo.InvariantCulture), ":", type, ":", JsonText.Strings(flagKey, text.ToString()))
            : null;
    }

    // The same data gives the same text. The walk stops as soon as it is too long or too deep.
    private static bool Canonical(StringBuilder into, IReadOnlyDictionary<string, Value> members, int depth)
    {
        if (depth > MaxDepth || into.Length + members.Count > MaxKey) return false;
        into.Append('{');
        var first = true;
        foreach (var name in members.Keys.Order(StringComparer.Ordinal))
        {
            if (!first) into.Append(',');
            first = false;
            if (into.Length + name.Length > MaxKey) return false;
            JsonText.String(into, name);
            into.Append(':');
            if (!Canonical(into, members[name], depth)) return false;
        }

        into.Append('}');
        return into.Length <= MaxKey;
    }

    private static bool Canonical(StringBuilder into, Value value, int depth)
    {
        if (value.IsStructure) return Canonical(into, value.AsStructure!.AsDictionary(), depth + 1);
        if (value.IsList)
        {
            if (depth + 1 > MaxDepth || into.Length + value.AsList!.Count > MaxKey) return false;
            into.Append('[');
            var first = true;
            foreach (var item in value.AsList!)
            {
                if (!first) into.Append(',');
                first = false;
                if (!Canonical(into, item, depth + 1)) return false;
            }

            into.Append(']');
        }
        else
        {
            if (value.IsNumber && !double.IsFinite(value.AsDouble!.Value)) return false;
            if (value.IsString && into.Length + value.AsString!.Length > MaxKey) return false;
            // A date is not the same context as its text.
            if (value.IsDateTime) into.Append('d');
            JsonText.Value(into, value);
        }

        return into.Length <= MaxKey;
    }

    public bool TryGet(string key, out object value)
    {
        lock (_order)
        {
            if (!_entries.TryGetValue(key, out var node))
            {
                value = null!;
                return false;
            }

            _order.Remove(node);
            _order.AddLast(node);
            value = node.Value.Value;
            return true;
        }
    }

    public void Set(string key, object value)
    {
        lock (_order)
        {
            if (_max == 0 || _entries.ContainsKey(key)) return;
            if (_entries.Count >= _max)
            {
                _entries.Remove(_order.First!.Value.Key);
                _order.RemoveFirst();
            }

            _entries[key] = _order.AddLast((key, value));
        }
    }

    public void Clear()
    {
        lock (_order)
        {
            _entries.Clear();
            _order.Clear();
        }
    }
}
