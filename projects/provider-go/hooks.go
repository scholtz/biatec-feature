package biatec

import (
	"context"

	of "github.com/open-feature/go-sdk/openfeature"
	"github.com/open-feature/go-sdk/openfeature/telemetry"
)

// TelemetryOptions of the telemetry hook.
type TelemetryOptions struct {
	// ExcludeValue leaves the value of the flag out, where it may be large or confidential.
	ExcludeValue bool
	// ExcludeContextID leaves the identifier of the subject out, which is the targeting key.
	ExcludeContextID bool
}

type telemetryHook struct {
	of.UnimplementedHook
	emit    func(context.Context, telemetry.EvaluationEvent)
	options TelemetryOptions
}

// TelemetryHook is the hook of Appendix D: one event feature_flag.evaluation for each
// evaluation, given to emit, for example to add it to the current span. The SDK builds the event
// and has no hook for it.
func TelemetryHook(emit func(context.Context, telemetry.EvaluationEvent), options TelemetryOptions) of.Hook {
	return &telemetryHook{emit: emit, options: options}
}

// Finally runs after every evaluation.
func (h *telemetryHook) Finally(ctx context.Context, hook of.HookContext, details of.InterfaceEvaluationDetails, _ of.HookHints) {
	result := telemetry.CreateEvaluationEvent(hook, details)
	if h.options.ExcludeValue {
		delete(result.Attributes, telemetry.ResultValueKey)
	}
	if h.options.ExcludeContextID {
		delete(result.Attributes, telemetry.ContextIDKey)
	}
	h.emit(ctx, result)
}

// contextHook adds the values of the edge, such as the region. They win over those of the
// application.
type contextHook struct {
	of.UnimplementedHook
	provider *Provider
}

func (h contextHook) Before(context.Context, of.HookContext, of.HookHints) (*of.EvaluationContext, error) {
	values := h.provider.syncContext()
	if len(values) == 0 {
		return nil, nil
	}
	key, _ := values[of.TargetingKey].(string)
	added := of.NewEvaluationContext(key, values)
	return &added, nil
}

// exposureHook reports who was served what, for experiments.
type exposureHook struct {
	of.UnimplementedHook
	provider *Provider
}

func (h exposureHook) After(_ context.Context, hook of.HookContext, details of.InterfaceEvaluationDetails, _ of.HookHints) error {
	if collector := h.provider.events(details.FlagMetadata["biatecExposure"] == true); collector != nil {
		collector.Exposure(hook, details)
	}
	return nil
}
