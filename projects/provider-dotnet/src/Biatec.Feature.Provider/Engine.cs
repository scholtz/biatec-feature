using System.Collections.Concurrent;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Wasmtime;

namespace Biatec.Feature.Provider;

/// <summary>One instance of the engine of the edge, the WebAssembly module of it. For one thread at a time.</summary>
internal sealed class EngineInstance : IDisposable
{
    private const long MemoryCap = 1L << 30;

    // Compiled once for the process. Failure, such as a missing native library, is reported again each time.
    private static readonly Lazy<(Wasmtime.Engine Engine, Module Module)> Compiled = new(Compile);

    private readonly Store _store;
    private readonly Memory _memory;
    private readonly Func<int, int> _alloc;
    private readonly Action<int, int> _free;
    private readonly Func<int, int, long> _load;
    private readonly Func<int, int, long> _evaluate;

    public EngineInstance()
    {
        var (engine, module) = Compiled.Value;
        _store = new Store(engine);
        _store.SetLimits(memorySize: MemoryCap);
        var instance = new Instance(_store, module, []);
        var version = instance.GetFunction<int>("biatec_abi_version")?.Invoke();
        if (version != 1) throw new InvalidOperationException($"the engine module has ABI version {version}, not 1");
        _memory = instance.GetMemory("memory") ?? throw new InvalidOperationException("the engine module has no memory");
        _alloc = instance.GetFunction<int, int>("biatec_alloc")!;
        _free = instance.GetAction<int, int>("biatec_free")!;
        _load = instance.GetFunction<int, int, long>("biatec_load")!;
        _evaluate = instance.GetFunction<int, int, long>("biatec_evaluate")!;
    }

    /// <summary>Which document it holds.</summary>
    public long Generation { get; set; }

    private static (Wasmtime.Engine, Module) Compile()
    {
        var engine = new Wasmtime.Engine();
        using var stream = typeof(EngineInstance).Assembly.GetManifestResourceStream("biatec_engine.wasm")!;
        return (engine, Module.FromStream(engine, "biatec_engine", stream));
    }

    public byte[] Load(ReadOnlySpan<byte> document) => Call(_load, document);

    public byte[] Evaluate(ReadOnlySpan<byte> request) => Call(_evaluate, request);

    private byte[] Call(Func<int, int, long> function, ReadOnlySpan<byte> input)
    {
        var pointer = 0;
        if (input.Length > 0)
        {
            pointer = _alloc(input.Length);
            if (pointer == 0) throw new EngineRefusedException($"the engine takes no input of {input.Length} bytes");
            // The address is unsigned, and the memory may have grown: the span is taken anew.
            input.CopyTo(_memory.GetSpan((uint)pointer, input.Length));
        }

        var packed = (ulong)function(pointer, input.Length);
        if (pointer != 0) _free(pointer, input.Length);
        return _memory.GetSpan((long)(packed >> 32), (int)(packed & 0xffffffff)).ToArray();
    }

    public void Dispose() => _store.Dispose();
}

/// <summary>The engine did not take an input. The instance is as before.</summary>
internal sealed class EngineRefusedException(string message) : Exception(message);

/// <summary>A document that is loaded, and what the provider reads from it itself.</summary>
internal sealed record LoadedFlags(
    long Generation,
    byte[] Document,
    string Version,
    OpenFeature.Model.Structure? Context)
{
    // Worked out when the cache first asks, outside the locks of the provider.
    private readonly Lazy<IReadOnlySet<string>?> _timed = new(() => Targeting.TimeDependent(Document));

    /// <summary>Whether the rules have been looked at.</summary>
    public bool Walked => _timed.IsValueCreated;

    /// <summary>Whether an answer for this flag stays the same for the same context.</summary>
    public bool Cacheable(string flagKey) => _timed.Value is { } timed && !timed.Contains(flagKey);
}

/// <summary>
/// The flags of one run of the provider in instances of the engine: one takes new documents and tells what
/// changed, the others evaluate, as many at once as there are, and are given the document when they are used.
/// </summary>
internal sealed class FlagEngines(int size) : IDisposable
{
    private readonly object _loaderLock = new();
    private readonly SemaphoreSlim _slots = new(Math.Max(1, size));
    private readonly ConcurrentBag<EngineInstance> _idle = [];
    private EngineInstance? _loader;
    private long _generation;
    private volatile LoadedFlags? _loaded;
    private volatile bool _disposed;

    public LoadedFlags? Loaded => _loaded;

    /// <summary>Called before a document is given to the loader. A test throws here as a trap would.</summary>
    internal Action<byte[]>? BeforeLoad { get; set; }

    private byte[] Feed(EngineInstance instance, byte[] document)
    {
        BeforeLoad?.Invoke(document);
        return instance.Load(document);
    }

    /// <summary>
    /// Replaces all flags and the context of the edge. Throws, and keeps the ones before, when the text cannot
    /// be used. Returns the keys of the flags that changed.
    /// </summary>
    public IReadOnlyList<string> Load(string text, OpenFeature.Model.Structure? context)
    {
        var document = Encoding.UTF8.GetBytes(text);
        lock (_loaderLock)
        {
            if (_disposed) return [];
            if (_loader is null)
            {
                var fresh = new EngineInstance();
                // The one before trapped: the last document that loaded is loaded again, not the one that may
                // have caused it. Until that works, nothing else is loaded.
                try
                {
                    if (_loaded is { } last) Feed(fresh, last.Document);
                }
                catch
                {
                    fresh.Dispose();
                    throw;
                }

                _loader = fresh;
            }

            byte[] answer;
            try
            {
                answer = Feed(_loader, document);
            }
            catch (Exception error) when (error is not EngineRefusedException)
            {
                _loader.Dispose();
                _loader = null;
                throw;
            }

            using var json = JsonDocument.Parse(answer);
            if (json.RootElement.TryGetProperty("error", out var failure))
            {
                throw new InvalidDataException(failure.GetProperty("message").GetString());
            }

            var changed = json.RootElement.GetProperty("changed").EnumerateArray().Select(e => e.GetString()!).ToList();
            _loaded = new LoadedFlags(
                ++_generation,
                document,
                Convert.ToHexStringLower(SHA256.HashData(document))[..16],
                context);
            return changed;
        }
    }

    /// <summary>The answer of the engine to a request, with the flags that are loaded.</summary>
    public byte[] Evaluate(ReadOnlySpan<byte> request)
    {
        _slots.Wait();
        EngineInstance? instance = null;
        try
        {
            if (!_idle.TryTake(out instance)) instance = new EngineInstance();
            var flags = _loaded!;
            if (instance.Generation != flags.Generation)
            {
                instance.Load(flags.Document);
                instance.Generation = flags.Generation;
            }

            return instance.Evaluate(request);
        }
        catch (Exception error) when (error is not EngineRefusedException)
        {
            // After a trap the instance is of no use any more.
            instance?.Dispose();
            instance = null;
            throw;
        }
        finally
        {
            if (instance is not null)
            {
                _idle.Add(instance);
                if (_disposed) Drain();
            }

            _slots.Release();
        }
    }

    private void Drain()
    {
        while (_idle.TryTake(out var instance)) instance.Dispose();
    }

    public void Dispose()
    {
        lock (_loaderLock)
        {
            _disposed = true;
            _loader?.Dispose();
            _loader = null;
        }

        // Instances that are evaluating are disposed when they are handed back.
        Drain();
    }
}
