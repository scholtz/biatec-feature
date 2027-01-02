using Microsoft.Extensions.Logging;

namespace Biatec.Feature.Provider;

/// <summary>Settings of <see cref="BiatecFeatureProvider"/>.</summary>
public sealed class BiatecFeatureOptions
{
    /// <summary><c>host:port</c> of the flagd sync port of the edge, usually 8013. Required.</summary>
    public string Address { get; set; } = "";

    /// <summary>Server SDK key. Required.</summary>
    public string Key { get; set; } = "";

    /// <summary>Name of the project. Not needed when the key belongs to one.</summary>
    public string? Project { get; set; }

    /// <summary>Connects with TLS, trusting the certificates of the system unless <see cref="RootCertificates"/> is set.</summary>
    public bool Tls { get; set; }

    /// <summary>Root certificates in PEM form that the certificate of the edge has to chain to. Setting them turns TLS on.</summary>
    public string? RootCertificates { get; set; }

    /// <summary>Base address of the HTTP port of the edge, usually <c>http://…:8080</c>, for exposures and tracking. Without it nothing is sent.</summary>
    public Uri? Url { get; set; }

    /// <summary>Between deliveries of events.</summary>
    public TimeSpan FlushInterval { get; set; } = TimeSpan.FromSeconds(5);

    /// <summary>Longest wait for the last events and writes on shutdown.</summary>
    public TimeSpan CloseTimeout { get; set; } = TimeSpan.FromSeconds(5);

    /// <summary>How long initialization waits for the edge before it turns to the saved copy, or fails.</summary>
    public TimeSpan ConnectTimeout { get; set; } = TimeSpan.FromSeconds(2);

    /// <summary>Pause before the first retry of a connection. Doubles up to <see cref="MaxBackoff"/>.</summary>
    public TimeSpan Backoff { get; set; } = TimeSpan.FromMilliseconds(500);

    /// <summary>Longest pause between connection attempts.</summary>
    public TimeSpan MaxBackoff { get; set; } = TimeSpan.FromSeconds(30);

    /// <summary>Keeps the last flags, so that the application can start while the edge cannot be reached. Off by default.</summary>
    public SavedCopyOptions? Copy { get; set; }

    /// <summary>Keeps results in memory and answers the same evaluation again with the reason <c>CACHED</c>. Off by default.</summary>
    public EvaluationCacheOptions? Cache { get; set; }

    /// <summary>
    /// Declares the provider domain-scoped: bind it to one domain only. The <see cref="Domain"/> is then part of
    /// the identity of the saved copy.
    /// </summary>
    public bool DomainScoped { get; set; }

    /// <summary>
    /// The domain that a domain-scoped provider is bound to. The .NET SDK does not tell a provider its domain,
    /// so the application does. <c>AddBiatecFeature(domain, …)</c> sets it.
    /// </summary>
    public string? Domain { get; set; }

    /// <summary>
    /// How many instances of the engine may evaluate at the same time. Each holds the flags once, plus one that
    /// loads new flags. Further evaluations wait for a free one.
    /// </summary>
    public int Engines { get; set; } = Math.Clamp(Environment.ProcessorCount, 1, 4);

    /// <summary>Where the provider logs. Nothing is logged without one.</summary>
    public ILogger? Logger { get; set; }
}

/// <summary>Where and how the copy of the flags is saved: <see cref="Directory"/> or <see cref="Redis"/>.</summary>
public sealed class SavedCopyOptions
{
    /// <summary>A directory that only the application can write to.</summary>
    public string? Directory { get; set; }

    /// <summary>Redis, for containers without a disk that outlives them.</summary>
    public RedisCopyOptions? Redis { get; set; }

    /// <summary>Older copies are not used. Without it a copy never expires.</summary>
    public TimeSpan? MaxAge { get; set; }

    /// <summary>
    /// While the edge can be reached, the copy is written again this often. Default: the smaller of five minutes
    /// and a quarter of <see cref="MaxAge"/>, at least one second.
    /// </summary>
    public TimeSpan? Refresh { get; set; }
}

/// <summary>Settings of the evaluation cache.</summary>
public sealed class EvaluationCacheOptions
{
    /// <summary>How many results are kept; the one that was not used the longest is dropped.</summary>
    public int Max { get; set; } = 1000;
}
