using System.Collections.Concurrent;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.Extensions.Logging;

namespace Biatec.Feature.Provider;

/// <summary>Which flags a copy holds: of which edge, project, key and domain. Only a hash of it is kept.</summary>
internal static class CopyIdentity
{
    public static string Id(string address, string? project, string key, string? domain)
    {
        List<string> parts = [address, project ?? "", Sha256(JsonText.Trim(key))];
        if (domain is not null) parts.Add(domain);
        return Sha256(JsonText.Strings([.. parts]));
    }

    private static string Sha256(string text) => Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes(text)));
}

/// <summary>The parts that the directory and Redis write alike.</summary>
internal static class CopyContent
{
    private const double MaxSavedAt = 9e15;

    /// <summary>The members <c>id</c>, <c>flags</c>, <c>context</c> and <c>savedAt</c>, without the braces.</summary>
    public static void Members(StringBuilder into, string id, FlagSnapshot snapshot, long savedAt)
    {
        into.Append("\"id\":");
        JsonText.String(into, id);
        into.Append(",\"flags\":");
        JsonText.String(into, snapshot.Flags);
        if (snapshot.Context is { } context)
        {
            into.Append(",\"context\":");
            JsonText.Object(into, context);
        }

        into.Append(",\"savedAt\":").Append(savedAt.ToString(CultureInfo.InvariantCulture));
    }

    /// <summary>What the object holds, or null when it is not a copy of the flags with this identity.</summary>
    public static SavedFlags? Read(JsonElement content, string id)
    {
        if (content.ValueKind != JsonValueKind.Object
            || !content.TryGetProperty("id", out var foundId) || foundId.ValueKind != JsonValueKind.String || foundId.GetString() != id
            || !content.TryGetProperty("flags", out var flags) || flags.ValueKind != JsonValueKind.String
            || !content.TryGetProperty("savedAt", out var savedAt) || savedAt.ValueKind != JsonValueKind.Number
            // A time that no clock gives: somebody made this.
            || !savedAt.TryGetDouble(out var at) || !(at >= 0 && at <= MaxSavedAt))
        {
            return null;
        }

        var context = content.TryGetProperty("context", out var found) && found.ValueKind == JsonValueKind.Object
            ? JsonText.ToStructure(found)
            : null;
        return new SavedFlags(new FlagSnapshot(flags.GetString()!, context), (long)at);
    }

    public static bool IsVersionOne(JsonElement element) =>
        element.ValueKind == JsonValueKind.Object && element.TryGetProperty("version", out var version)
        && version.ValueKind == JsonValueKind.Number && version.GetDouble() == 1;
}

/// <summary>
/// The copies that have to be deleted, by name: none of them is used before it is gone. It is kept outside the
/// stores, because a provider that is started again, or another one of the process, has a store of its own. A
/// deletion is noted before it is tried, so that it also counts while it is under way.
/// </summary>
internal sealed class Deletions
{
    private readonly ConcurrentDictionary<(object, string), object> _pending = new();

    private readonly ConcurrentDictionary<(object, string), object> _last = new();

    /// <summary>Notes that the copy has to go.</summary>
    public object Want((object, string) name) => _last[name] = _pending[name] = new object();

    /// <summary>The latest request ever made for this copy, also when it is done.</summary>
    public object? Latest((object, string) name) => _last.GetValueOrDefault(name);

    /// <summary>The request that is open for this copy, if any.</summary>
    public object? Of((object, string) name) => _pending.GetValueOrDefault(name);

    /// <summary>The copy of this request is gone or replaced. A request made since then stays.</summary>
    public void Done((object, string) name, object? request)
    {
        if (request is not null) _pending.TryRemove(new KeyValuePair<(object, string), object>(name, request));
    }
}

/// <summary>
/// The last flags in a file. The name tells the edge and the project, the content does not hold the key of the
/// SDK, and only the owner can read it. Anything that is not as expected counts as no copy.
/// </summary>
internal sealed class DirectoryCopy : ICopyStore
{
    private static readonly Deletions Deletions = new();

    private readonly string _directory;
    private readonly string _id;
    private readonly TimeProvider _time;
    private readonly (object, string) _name;

    public DirectoryCopy(string directory, string id, TimeProvider time)
    {
        _directory = directory;
        _id = id;
        _time = time;
        File = Path.Combine(directory, $"{id[..24]}.json");
        _name = (string.Empty, Path.GetFullPath(File));
    }

    public string File { get; }

    public async Task<SavedFlags?> ReadAsync()
    {
        try
        {
            // A copy that had to be deleted is not used: it is deleted now, if it is not gone yet.
            if (Deletions.Of(_name) is { } wanted)
            {
                System.IO.File.Delete(File);
                Deletions.Done(_name, wanted);
                return null;
            }

            if (!System.IO.File.Exists(File) || !IsOwned(File)) return null;
            using var json = JsonDocument.Parse(await System.IO.File.ReadAllTextAsync(File).ConfigureAwait(false));
            return CopyContent.IsVersionOne(json.RootElement) ? CopyContent.Read(json.RootElement, _id) : null;
        }
        catch (Exception)
        {
            return null;
        }
    }

    // .NET does not tell the owner of a file. Only the owner (or root) may set its mode, so a file of another
    // user fails here. Windows has no owners in this sense.
    internal static bool IsOwned(string file)
    {
        if (OperatingSystem.IsWindows()) return true;
        try
        {
            System.IO.File.SetUnixFileMode(file, UnixFileMode.UserRead | UnixFileMode.UserWrite);
            return true;
        }
        catch (Exception)
        {
            return false;
        }
    }

    public async Task WriteAsync(FlagSnapshot snapshot)
    {
        // A deletion that is asked for while this is written still counts.
        var replaced = Deletions.Of(_name);
        if (OperatingSystem.IsWindows()) Directory.CreateDirectory(_directory);
        else Directory.CreateDirectory(_directory, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);

        var content = new StringBuilder("{\"version\":1,");
        CopyContent.Members(content, _id, snapshot, _time.GetUtcNow().ToUnixTimeMilliseconds());
        content.Append('}');

        // Written next to the file and renamed, so that nobody reads half of it.
        var temporary = $"{File}.{Environment.ProcessId}.{Path.GetRandomFileName()}.tmp";
        try
        {
            var options = new FileStreamOptions { Mode = FileMode.CreateNew, Access = FileAccess.Write };
            if (!OperatingSystem.IsWindows()) options.UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite;
            await using (var stream = new FileStream(temporary, options))
            {
                await stream.WriteAsync(Encoding.UTF8.GetBytes(content.ToString())).ConfigureAwait(false);
            }

            System.IO.File.Move(temporary, File, overwrite: true);
            Deletions.Done(_name, replaced);
        }
        finally
        {
            if (System.IO.File.Exists(temporary)) System.IO.File.Delete(temporary);
        }
    }

    public Task ClearAsync()
    {
        var wanted = Deletions.Want(_name);
        try
        {
            System.IO.File.Delete(File);
            Deletions.Done(_name, wanted);
        }
        catch (DirectoryNotFoundException)
        {
            Deletions.Done(_name, wanted);
        }
        catch (Exception)
        {
            // Noted: it is not used until it is gone.
        }

        return Task.CompletedTask;
    }
}

/// <summary>
/// Writes and deletes the copy one after the other, so that an older snapshot does not replace a newer one.
/// What arrives while a write is under way replaces what was waiting.
/// </summary>
internal sealed class CopyWriter(ICopyStore store, Action<Exception> failed, Task after)
{
    private readonly object _lock = new();
    private Task _chain = after;
    private FlagSnapshot? _next;
    private bool _clearing;
    private bool _scheduled;

    public void Write(FlagSnapshot snapshot)
    {
        lock (_lock)
        {
            _next = snapshot;
            Schedule();
        }
    }

    /// <summary>Deletes the copy, after a write that is under way, so that it does not bring the copy back.</summary>
    public void Clear()
    {
        lock (_lock)
        {
            _clearing = true;
            _next = null;
            Schedule();
        }
    }

    /// <summary>When everything asked for so far is done. Never fails.</summary>
    public Task Idle()
    {
        lock (_lock) return _chain;
    }

    private void Schedule()
    {
        if (_scheduled) return;
        _scheduled = true;
        var before = _chain;
        _chain = Task.Run(async () =>
        {
            await before.ConfigureAwait(false);
            await Run().ConfigureAwait(false);
        });
    }

    private async Task Run()
    {
        bool clearing;
        FlagSnapshot? next;
        lock (_lock)
        {
            (clearing, next) = (_clearing, _next);
            (_scheduled, _clearing, _next) = (false, false, null);
        }

        try
        {
            if (clearing) await store.ClearAsync().ConfigureAwait(false);
            if (next is not null) await store.WriteAsync(next).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            failed(error);
        }
    }
}
