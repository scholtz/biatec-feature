using System.Diagnostics;
using System.Threading.Channels;
using OpenFeature.Model;

namespace Biatec.Feature.Provider;

/// <summary>
/// Hands events to the SDK in their order, without ever making the provider wait: the channel of a provider
/// holds one event, has no reader without the SDK, and is closed by the SDK when the provider is replaced.
/// </summary>
internal sealed class EventPump(ChannelWriter<object> channel)
{
    private readonly Channel<(ProviderEventPayload Event, long NotBefore)> _queue =
        Channel.CreateBounded<(ProviderEventPayload, long)>(new BoundedChannelOptions(1000) { FullMode = BoundedChannelFullMode.DropOldest });
    private int _started;

    /// <param name="payload">The event.</param>
    /// <param name="notBefore">A time of <see cref="Stopwatch.GetTimestamp"/> before which it is held back, with all after it.</param>
    public void Emit(ProviderEventPayload payload, long notBefore = 0)
    {
        if (Interlocked.Exchange(ref _started, 1) == 0) _ = Task.Run(Run);
        _queue.Writer.TryWrite((payload, notBefore));
    }

    private async Task Run()
    {
        await foreach (var (payload, notBefore) in _queue.Reader.ReadAllAsync().ConfigureAwait(false))
        {
            var now = Stopwatch.GetTimestamp();
            if (notBefore > now) await Task.Delay(Stopwatch.GetElapsedTime(now, notBefore)).ConfigureAwait(false);
            try
            {
                await channel.WriteAsync(payload).ConfigureAwait(false);
            }
            catch (ChannelClosedException)
            {
                // The SDK has let go of the provider.
            }
        }
    }
}
