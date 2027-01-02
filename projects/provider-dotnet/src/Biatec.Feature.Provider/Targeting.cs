using System.Text.Json;

namespace Biatec.Feature.Provider;

/// <summary>What the evaluation cache has to know about the rules: which can answer differently for the same context.</summary>
internal static class Targeting
{
    /// <summary>Operators whose answer depends only on their arguments. <c>var</c> is looked at for what it reads.</summary>
    private static readonly HashSet<string> Pure = new(StringComparer.Ordinal)
    {
        "var", "missing", "missing_some", "if", "==", "===", "!=", "!==", "!", "!!", "or", "and", ">", ">=", "<", "<=", "max", "min",
        "+", "-", "*", "/", "%", "map", "filter", "reduce", "all", "none", "some", "merge", "in", "cat", "substr", "log",
        "starts_with", "ends_with", "sem_ver", "fractional", "resolve",
    };

    /// <summary>
    /// The flags whose targeting reads the time, a name that is only known when it runs, or uses an operator
    /// that is not known here, which could do either. Null when the document cannot be read here.
    /// </summary>
    public static IReadOnlySet<string>? TimeDependent(byte[] document)
    {
        var result = new HashSet<string>(StringComparer.Ordinal);
        JsonDocument parsed;
        try
        {
            parsed = JsonDocument.Parse(document, new JsonDocumentOptions { MaxDepth = 1000 });
        }
        catch (JsonException)
        {
            return null;
        }

        using var json = parsed;
        var root = json.RootElement;
        if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("flags", out var flags) || flags.ValueKind != JsonValueKind.Object)
        {
            return result;
        }

        var evaluators = root.TryGetProperty("$evaluators", out var found) && found.ValueKind == JsonValueKind.Object ? found : default;
        // Asked once for each evaluator: evaluators that use each other twice would otherwise take for ever.
        var known = new Dictionary<string, bool>(StringComparer.Ordinal);
        var path = new HashSet<string>(StringComparer.Ordinal);

        bool Fixed(JsonElement name) => name.ValueKind == JsonValueKind.Number
            || (name.ValueKind == JsonValueKind.String && name.GetString() is { Length: > 0 } text
                && (!text.StartsWith("$flagd", StringComparison.Ordinal) || text == "$flagd.flagKey"));

        bool Timed(JsonElement node, int depth)
        {
            if (depth > 500) return true;
            if (node.ValueKind == JsonValueKind.Array) return node.EnumerateArray().Any(item => Timed(item, depth + 1));
            if (node.ValueKind != JsonValueKind.Object) return false;
            foreach (var member in node.EnumerateObject())
            {
                var argument = member.Value;
                if (member.Name == "var")
                {
                    var list = argument.ValueKind == JsonValueKind.Array;
                    if (list && argument.GetArrayLength() == 0) return true;
                    if (!Fixed(list ? argument[0] : argument)) return true;
                    if (list && argument.EnumerateArray().Skip(1).Any(item => Timed(item, depth + 1))) return true;
                }
                else if (member.Name == "$ref" && argument.ValueKind == JsonValueKind.String)
                {
                    if (Referenced(argument.GetString()!, depth + 1)) return true;
                }
                else if (!Pure.Contains(member.Name) || Timed(argument, depth + 1))
                {
                    return true;
                }
            }

            return false;
        }

        bool Referenced(string name, int depth)
        {
            if (known.TryGetValue(name, out var answer)) return answer;
            // A circle, and a name that is not there, add nothing.
            if (evaluators.ValueKind != JsonValueKind.Object || !evaluators.TryGetProperty(name, out var evaluator) || !path.Add(name))
            {
                return false;
            }

            answer = Timed(evaluator, depth);
            path.Remove(name);
            known[name] = answer;
            return answer;
        }

        foreach (var flag in flags.EnumerateObject())
        {
            try
            {
                if (flag.Value.ValueKind == JsonValueKind.Object && flag.Value.TryGetProperty("targeting", out var targeting) && Timed(targeting, 0))
                {
                    result.Add(flag.Name);
                }
            }
            catch (InvalidOperationException)
            {
                // Half of a surrogate pair in a name: the flag, if it can be asked for at all, is not cached.
                path.Clear();
                try
                {
                    result.Add(flag.Name);
                }
                catch (InvalidOperationException)
                {
                    // Nobody can ask for it.
                }
            }
        }

        return result;
    }
}
