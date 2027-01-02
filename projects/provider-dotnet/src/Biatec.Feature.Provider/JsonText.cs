using System.Globalization;
using System.Text;
using System.Text.Json;
using OpenFeature.Model;

namespace Biatec.Feature.Provider;

/// <summary>
/// Compact JSON as ECMAScript <c>JSON.stringify</c> writes it, which the identity and the signature of the saved
/// copy are made of. <c>System.Text.Json</c> escapes characters that it does not.
/// </summary>
internal static class JsonText
{
    /// <summary>The characters that <c>String.prototype.trim</c> removes. <c>string.Trim()</c> removes others.</summary>
    private static readonly char[] TrimCharacters =
    [
        '\t', '\n', '\v', '\f', '\r', ' ', '\u00a0', '\u1680', '\u2000', '\u2001', '\u2002', '\u2003', '\u2004',
        '\u2005', '\u2006', '\u2007', '\u2008', '\u2009', '\u200a', '\u2028', '\u2029', '\u202f', '\u205f', '\u3000', '\ufeff',
    ];

    public static string Trim(string text) => text.Trim(TrimCharacters);

    public static void String(StringBuilder into, string value)
    {
        into.Append('"');
        for (var i = 0; i < value.Length; i++)
        {
            var c = value[i];
            switch (c)
            {
                case '"': into.Append("\\\""); break;
                case '\\': into.Append("\\\\"); break;
                case '\b': into.Append("\\b"); break;
                case '\t': into.Append("\\t"); break;
                case '\n': into.Append("\\n"); break;
                case '\f': into.Append("\\f"); break;
                case '\r': into.Append("\\r"); break;
                default:
                    if (char.IsHighSurrogate(c) && i + 1 < value.Length && char.IsLowSurrogate(value[i + 1]))
                    {
                        into.Append(c).Append(value[++i]);
                    }
                    else if (c < 0x20 || char.IsSurrogate(c))
                    {
                        into.Append("\\u").Append(((int)c).ToString("x4", CultureInfo.InvariantCulture));
                    }
                    else
                    {
                        into.Append(c);
                    }

                    break;
            }
        }

        into.Append('"');
    }

    public static string String(string value)
    {
        var text = new StringBuilder(value.Length + 2);
        String(text, value);
        return text.ToString();
    }

    public static string Strings(params string[] values) => "[" + string.Join(",", values.Select(String)) + "]";

    public static void Number(StringBuilder into, double value) =>
        into.Append(double.IsFinite(value) ? value.ToString("R", CultureInfo.InvariantCulture) : "null");

    /// <summary>A date as date conditions compare it. A time of unknown kind is taken as UTC.</summary>
    public static string Date(DateTime value) =>
        (value.Kind == DateTimeKind.Unspecified ? value : value.ToUniversalTime())
        .ToString("yyyy-MM-dd'T'HH:mm:ss.fff'Z'", CultureInfo.InvariantCulture);

    // Deeper than any real context; without a limit a very deep one would end the process.
    private const int MaxDepth = 200;

    public static void Value(StringBuilder into, Value? value, int depth = 0)
    {
        if (value is null || value.IsNull || depth > MaxDepth)
        {
            into.Append("null");
        }
        else if (value.IsBoolean)
        {
            into.Append(value.AsBoolean!.Value ? "true" : "false");
        }
        else if (value.IsNumber)
        {
            Number(into, value.AsDouble!.Value);
        }
        else if (value.IsString)
        {
            String(into, value.AsString!);
        }
        else if (value.IsDateTime)
        {
            String(into, Date(value.AsDateTime!.Value));
        }
        else if (value.IsList)
        {
            into.Append('[');
            var first = true;
            foreach (var item in value.AsList!)
            {
                if (!first) into.Append(',');
                first = false;
                Value(into, item, depth + 1);
            }

            into.Append(']');
        }
        else
        {
            Object(into, value.AsStructure!, depth);
        }
    }

    public static void Object(StringBuilder into, IEnumerable<KeyValuePair<string, Value>> members, int depth = 0)
    {
        into.Append('{');
        var first = true;
        foreach (var (name, value) in members)
        {
            if (!first) into.Append(',');
            first = false;
            String(into, name);
            into.Append(':');
            Value(into, value, depth + 1);
        }

        into.Append('}');
    }

    /// <summary>What JSON says, as a value of OpenFeature.</summary>
    public static Value ToValue(JsonElement element) => element.ValueKind switch
    {
        JsonValueKind.True => new Value(true),
        JsonValueKind.False => new Value(false),
        JsonValueKind.Number => new Value(element.GetDouble()),
        JsonValueKind.String => new Value(element.GetString()!),
        JsonValueKind.Array => new Value(element.EnumerateArray().Select(ToValue).ToList()),
        JsonValueKind.Object => new Value(ToStructure(element)),
        _ => new Value(),
    };

    public static Structure ToStructure(JsonElement element)
    {
        var members = new Dictionary<string, Value>(StringComparer.Ordinal);
        // The last of two members with one name counts, as in JSON.parse.
        foreach (var member in element.EnumerateObject()) members[member.Name] = ToValue(member.Value);
        return new Structure(members);
    }
}
