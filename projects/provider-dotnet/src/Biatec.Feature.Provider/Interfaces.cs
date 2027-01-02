using OpenFeature.Model;

namespace Biatec.Feature.Provider;

/// <summary>All flags of a project, in the format of flagd, and what the edge adds to every evaluation.</summary>
/// <param name="Flags">The flag definition document.</param>
/// <param name="Context">The <c>sync_context</c> of the edge, if it sent one.</param>
public sealed record FlagSnapshot(string Flags, Structure? Context = null);

/// <summary>Why the flags do not come.</summary>
/// <param name="Refused">The edge answered and said no; otherwise it cannot be reached, and a saved copy may be used.</param>
/// <param name="Fatal">Nothing will ever make it work, such as settings that cannot be used.</param>
/// <param name="Message">For people.</param>
public sealed record SourceFailure(bool Refused, string Message, bool Fatal = false);

/// <summary>What a <see cref="IFlagSource"/> reports to. Calls are made one after the other.</summary>
public interface IFlagListener
{
    /// <summary>Flags arrived.</summary>
    void Snapshot(FlagSnapshot snapshot);

    /// <summary>The flags do not come, for now or for good.</summary>
    void Failure(SourceFailure failure);
}

/// <summary>Where the flags come from.</summary>
public interface IFlagSource
{
    /// <summary>Delivers snapshots and failures until <paramref name="stop"/> is cancelled. Returns at once.</summary>
    void Watch(IFlagListener listener, CancellationToken stop);
}

/// <summary>A saved snapshot.</summary>
/// <param name="Snapshot">The flags.</param>
/// <param name="SavedAt">When it was written, in milliseconds since 1970.</param>
public sealed record SavedFlags(FlagSnapshot Snapshot, long SavedAt);

/// <summary>What is kept between two starts of the application.</summary>
public interface ICopyStore
{
    /// <summary>The saved flags, or null if there are none or they cannot be used. Never throws.</summary>
    Task<SavedFlags?> ReadAsync();

    /// <summary>Saves the flags. Throws when they could not be saved.</summary>
    Task WriteAsync(FlagSnapshot snapshot);

    /// <summary>Deletes the copy. Never throws.</summary>
    Task ClearAsync();
}

/// <summary>Collects experiment data and delivers it in the background.</summary>
public interface IEventCollector
{
    /// <summary>Somebody saw a variant. Called after an evaluation; must not block or throw.</summary>
    void Expose(string flagKey, string variant, EvaluationContext context, ImmutableMetadata metadata);

    /// <summary>Something that an experiment measures happened. Must not block or throw.</summary>
    void Track(string name, string targetingKey, double value, IReadOnlyDictionary<string, Value> fields);

    /// <summary>Delivers what is left and stops.</summary>
    Task CloseAsync();
}

/// <summary>What the provider is built from. Anything left out is made from the options.</summary>
public sealed class BiatecFeatureParts
{
    /// <summary>Where the flags come from.</summary>
    public IFlagSource? Source { get; init; }

    /// <summary>Where the copy is kept. The provider does not close it.</summary>
    public ICopyStore? Store { get; init; }

    /// <summary>The clock: for the age of copies, the time that rules see, and the timers.</summary>
    public TimeProvider? Time { get; init; }

    /// <summary>Makes the collector when the provider starts.</summary>
    public Func<IEventCollector>? Collector { get; init; }
}
