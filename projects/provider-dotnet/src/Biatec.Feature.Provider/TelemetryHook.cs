using OpenFeature;
using OpenFeature.Model;
using OpenFeature.Telemetry;

namespace Biatec.Feature.Provider;

/// <summary>
/// The telemetry hook of Appendix D: one event <c>feature_flag.evaluation</c> for each evaluation, handed to
/// the application. The hooks of the SDK (<c>TraceEnricherHook</c>) cannot leave out the value or the context
/// id, and do not use the targeting key as the context id, which the edge relies on.
/// </summary>
/// <param name="emit">Takes each event.</param>
/// <param name="excludeValue">Leaves the value of the flag out, where it may be large or confidential.</param>
/// <param name="excludeContextId">Leaves the identifier of the subject out, which is the targeting key.</param>
public sealed class TelemetryHook(Action<EvaluationEvent> emit, bool excludeValue = false, bool excludeContextId = false) : Hook
{
    /// <inheritdoc />
    public override ValueTask FinallyAsync<T>(HookContext<T> context, FlagEvaluationDetails<T> evaluationDetails,
        IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
    {
        var built = EvaluationEventBuilder<T>.Build(context, evaluationDetails);
        var attributes = built.Attributes.ToDictionary(a => a.Key, a => a.Value);
        if (attributes.GetValueOrDefault(TelemetryConstants.ContextId) is null)
        {
            if (context.EvaluationContext.TargetingKey is { } targetingKey) attributes[TelemetryConstants.ContextId] = targetingKey;
            else attributes.Remove(TelemetryConstants.ContextId);
        }

        if (excludeValue) attributes.Remove(TelemetryConstants.Value);
        if (excludeContextId) attributes.Remove(TelemetryConstants.ContextId);
        // The SDK catches what a finally hook throws.
        emit(new EvaluationEvent(built.Name, attributes));
        return default;
    }
}
