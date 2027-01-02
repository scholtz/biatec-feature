using System.Net.Http.Headers;
using System.Text;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Logging.Abstractions;
using OpenFeature.Model;

namespace Biatec.Feature.Provider;

/// <summary>
/// Collects experiment data and delivers it to the edge in the background. Errors never reach the application;
/// undelivered events are kept up to a limit.
/// </summary>
internal sealed class EventCollector : IEventCollector
{
    private const int MaxBatch = 1000;
    private const int MaxQueue = 10_000;
    private const double MaxValue = 1e15;
    private const int MaxContext = 8192;
    // The limits of custom fields, the same as those of the edge.
    private const int MaxFields = 20;
    private const int MaxFieldName = 100;
    private const int MaxFieldDepth = 5;
    private const int MaxFieldBytes = 2048;
    // The edge refuses 256 KiB.
    private const int MaxRequest = 200_000;
    private const int MaxChecked = 50;
    private const int MaxQueuedContexts = 1000;
    private const int MaxTries = 3;
    // The edge reads JSON 127 deep, and a context is inside three levels of a request.
    private const int MaxContextDepth = 100;

    // Order: in which the events were recorded; it is not part of what is sent.
    private readonly record struct Event(long Order, string Json, int Bytes, bool HasContext, string? Seen);

    private readonly object _lock = new();
    private readonly List<Event> _exposures = [];
    private readonly List<Event> _metrics = [];
    private readonly HashSet<string> _seen = new(StringComparer.Ordinal);
    private readonly Dictionary<string, int> _tries = new(StringComparer.Ordinal);
    private readonly SemaphoreSlim _delivery = new(1, 1);
    private readonly HttpClient _http;
    private readonly ITimer _timer;
    private readonly ILogger _logger;
    // Whether the last delivery failed or was refused: said once, not every few seconds. Only under _delivery.
    private bool _failing;
    private bool _refused;
    private long _order;
    private int _queuedContexts;

    public EventCollector(Uri url, string key, TimeSpan flushInterval, TimeProvider time, HttpMessageHandler? handler = null, TimeSpan? timeout = null,
        ILogger? logger = null)
    {
        _logger = logger ?? NullLogger.Instance;
        _http = handler is null ? new HttpClient() : new HttpClient(handler);
        _http.BaseAddress = new Uri(url.AbsoluteUri.TrimEnd('/') + "/");
        _http.Timeout = timeout ?? TimeSpan.FromSeconds(10);
        _http.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", JsonText.Trim(key));
        // A tick does nothing while a delivery is on its way, so that a server that does not answer cannot build
        // a queue of them.
        _timer = time.CreateTimer(_ => { if (_delivery.CurrentCount > 0) _ = FlushAsync(); }, null, flushInterval, flushInterval);
    }

    /// <summary>Evaluations whose context was too large, so that no exposure was sent.</summary>
    public long Dropped { get; private set; }

    /// <summary>Tracked events that were sent without their custom fields, because those were beyond the limits.</summary>
    public long DroppedFields { get; private set; }

    public void Expose(string flagKey, string variant, EvaluationContext context, ImmutableMetadata metadata)
    {
        var targetingKey = context.TargetingKey;
        if (string.IsNullOrEmpty(variant) || string.IsNullOrEmpty(targetingKey)) return;
        // The edge has decided if the answer says so. In process it only says that an experiment is running, and
        // the edge decides on the context that it gets.
        var experiment = Text(metadata, "experiment");
        var decided = experiment is not null;
        if (!decided && metadata.GetBool("biatecExposure") != true) return;

        var measured = experiment ?? Text(metadata, "biatecMeasurement");
        // The edge refuses a whole batch for one unreadable event.
        if (!Writable(flagKey) || !Writable(variant) || !Writable(targetingKey) || (measured is not null && !Writable(measured))) return;
        var identity = JsonText.Strings(flagKey, variant, targetingKey, measured ?? "");
        var json = new StringBuilder("{\"flag\":");
        JsonText.String(json, flagKey);
        json.Append(",\"variant\":");
        JsonText.String(json, variant);
        json.Append(",\"targetingKey\":");
        JsonText.String(json, targetingKey);

        lock (_lock)
        {
            // What does not fit is not remembered as sent: the next evaluation records it.
            if (_exposures.Count >= MaxQueue) return;
            var id = identity;
            if (!decided)
            {
                // Cheap checks first, because this runs for every evaluation.
                if (_tries.GetValueOrDefault(identity) >= MaxTries || _queuedContexts >= MaxQueuedContexts) return;
                var attributes = new StringBuilder();
                JsonText.Object(attributes, context.AsDictionary().OrderBy(m => m.Key, StringComparer.Ordinal));
                var text = attributes.ToString();
                // Half of a surrogate pair is escaped, which the edge cannot read.
                if (Encoding.UTF8.GetByteCount(text) > MaxContext || !Readable(context.AsDictionary(), 1))
                {
                    Dropped++;
                    return;
                }

                json.Append(",\"context\":").Append(text);
                id = identity + "\n" + text;
            }

            // The edge decides on the context, so another context is another try, a few times.
            if (!_seen.Add(id)) return;
            if (_seen.Count > MaxQueue)
            {
                _seen.Clear();
                _seen.Add(id);
            }

            if (!decided)
            {
                if (_tries.Count >= MaxQueue) _tries.Clear();
                _tries[identity] = _tries.GetValueOrDefault(identity) + 1;
            }

            if (!decided) _queuedContexts++;
            _exposures.Add(Make(json.Append('}').ToString(), !decided, id));
        }
    }

    private static string? Text(ImmutableMetadata metadata, string name)
    {
        if (metadata.GetString(name) is { } text) return text.Length > 0 ? text : null;
        if (metadata.GetDouble(name) is { } number) return number != 0 ? number.ToString(System.Globalization.CultureInfo.InvariantCulture) : null;
        return metadata.GetBool(name) == true ? "true" : null;
    }

    private static bool Writable(string text)
    {
        for (var i = 0; i < text.Length; i++)
        {
            if (text[i] == '\0') return false;
            if (!char.IsSurrogate(text[i])) continue;
            if (!char.IsHighSurrogate(text[i]) || i + 1 >= text.Length || !char.IsLowSurrogate(text[i + 1])) return false;
            i++;
        }

        return true;
    }

    // Whether the edge can read the names and texts. A NUL is allowed in a context.
    private static bool Readable(IEnumerable<KeyValuePair<string, Value>> members, int depth) =>
        depth <= MaxContextDepth && members.All(m => Readable(m.Key) && Readable(m.Value, depth));

    private static bool Readable(Value value, int depth) =>
        value.IsString ? Readable(value.AsString!)
        : value.IsStructure ? Readable(value.AsStructure!, depth + 1)
        : !value.IsList || (depth < MaxContextDepth && value.AsList!.All(item => Readable(item, depth + 1)));

    private static bool Readable(string text) => Writable(text.Replace('\0', ' '));

    public void Track(string name, string targetingKey, double value, IReadOnlyDictionary<string, Value> fields)
    {
        // The edge refuses a whole batch for one unreadable event.
        if (string.IsNullOrEmpty(name) || !Writable(name) || Encoding.UTF8.GetByteCount(name) > 100
            || !Writable(targetingKey) || !double.IsFinite(value) || Math.Abs(value) > MaxValue)
        {
            return;
        }

        var json = new StringBuilder("{\"name\":");
        JsonText.String(json, name);
        json.Append(",\"targetingKey\":");
        JsonText.String(json, targetingKey);
        json.Append(",\"value\":");
        JsonText.Number(json, value);
        var lost = false;
        if (fields.Count > 0)
        {
            var text = new StringBuilder();
            if (fields.Count <= MaxFields && Within(fields, 1))
            {
                JsonText.Object(text, fields);
            }

            if (text.Length > 0 && Encoding.UTF8.GetByteCount(text.ToString()) <= MaxFieldBytes) json.Append(",\"fields\":").Append(text);
            else lost = true;
        }

        lock (_lock)
        {
            if (lost) DroppedFields++;
            if (_metrics.Count < MaxQueue) _metrics.Add(Make(json.Append('}').ToString(), false));
        }
    }

    private static bool Within(IEnumerable<KeyValuePair<string, Value>> members, int depth) =>
        members.All(m => Writable(m.Key) && Encoding.UTF8.GetByteCount(m.Key) <= MaxFieldName && Within(m.Value, depth + 1));

    private static bool Within(Value value, int depth)
    {
        if (value.IsString) return value.AsString!.Length <= MaxFieldBytes && Writable(value.AsString!);
        if (value.IsStructure) return depth <= MaxFieldDepth && Within(value.AsStructure!, depth);
        if (value.IsList) return depth <= MaxFieldDepth && value.AsList!.Count <= MaxFieldBytes && value.AsList!.All(item => Within(item, depth + 1));
        return true;
    }

    private Event Make(string json, bool context, string? seen = null) =>
        new(_order++, json, Encoding.UTF8.GetByteCount(json) + 1, context, seen);

    /// <summary>Delivers what is queued, one request after the other.</summary>
    public async Task FlushAsync()
    {
        await _delivery.WaitAsync().ConfigureAwait(false);
        try
        {
            while (await DeliverAsync().ConfigureAwait(false))
            {
            }
        }
        finally
        {
            _delivery.Release();
        }
    }

    // Takes events from the front of a queue, as many as one request may have, and only those that were recorded
    // before the limit.
    private static List<Event> Take(List<Event> queue, ref int events, ref int bytes, ref int checks, long limit)
    {
        var count = 0;
        while (count < queue.Count && count < events && queue[count].Order < limit)
        {
            var next = queue[count];
            var check = next.HasContext ? 1 : 0;
            // One event always fits, whatever its size.
            if ((bytes < next.Bytes || checks < check) && count > 0) break;
            bytes -= next.Bytes;
            checks -= check;
            count++;
        }

        events -= count;
        var taken = queue.GetRange(0, count);
        queue.RemoveRange(0, count);
        return taken;
    }

    // One request. Tells whether there is more to send right after it.
    private async Task<bool> DeliverAsync()
    {
        List<Event> exposures, metrics;
        lock (_lock)
        {
            int events = MaxBatch, bytes = MaxRequest, checks = MaxChecked;
            exposures = Take(_exposures, ref events, ref bytes, ref checks, long.MaxValue);
            // The edge counts what a person does after the exposure of that person. So a metric waits until all
            // exposures that were recorded before it are sent, and sent with this request at the earliest.
            metrics = Take(_metrics, ref events, ref bytes, ref checks, _exposures.Count > 0 ? _exposures[0].Order : long.MaxValue);
            _queuedContexts -= exposures.Count(e => e.HasContext);
        }

        if (exposures.Count + metrics.Count == 0) return false;
        var body = $"{{\"exposures\":[{string.Join(',', exposures.Select(e => e.Json))}],\"metrics\":[{string.Join(',', metrics.Select(e => e.Json))}]}}";
        try
        {
            using var content = new StringContent(body, Encoding.UTF8, "application/json");
            using var response = await _http.PostAsync("v1/events", content).ConfigureAwait(false);
            var status = (int)response.StatusCode;
            if (status < 500 && status != 429)
            {
                if (response.IsSuccessStatusCode)
                {
                    (_failing, _refused) = (false, false);
                }
                else
                {
                    _logger.Log(_refused ? LogLevel.Debug : LogLevel.Warning,
                        "Biatec Feature: the edge refused {Events} events with status {Status}; they are dropped", exposures.Count + metrics.Count, status);
                    _refused = true;
                }

                lock (_lock) return _exposures.Count + _metrics.Count > 0;
            }

            Failed($"status {status}");
        }
        catch (Exception error)
        {
            Failed(error.Message);
        }

        lock (_lock)
        {
            _queuedContexts += exposures.Count(e => e.HasContext);
            _exposures.InsertRange(0, exposures);
            _metrics.InsertRange(0, metrics);
            // What was recorded while the request was on its way may have filled the queues again.
            if (_exposures.Count > MaxQueue)
            {
                foreach (var dropped in _exposures.Skip(MaxQueue))
                {
                    if (dropped.HasContext) _queuedContexts--;
                    _seen.Remove(dropped.Seen!);
                }

                _exposures.RemoveRange(MaxQueue, _exposures.Count - MaxQueue);
            }

            if (_metrics.Count > MaxQueue) _metrics.RemoveRange(MaxQueue, _metrics.Count - MaxQueue);
        }

        return false;
    }

    private void Failed(string why)
    {
        _logger.Log(_failing ? LogLevel.Debug : LogLevel.Warning, "Biatec Feature: events were not delivered, they are tried again: {Reason}", why);
        _failing = true;
    }

    public async Task CloseAsync()
    {
        await _timer.DisposeAsync().ConfigureAwait(false);
        await FlushAsync().ConfigureAwait(false);
        int left;
        lock (_lock) left = _exposures.Count + _metrics.Count;
        if (left > 0) _logger.LogWarning("Biatec Feature: {Events} events were not delivered and are lost", left);
        _http.Dispose();
    }
}
