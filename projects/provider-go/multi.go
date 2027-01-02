package biatec

import (
	"context"

	of "github.com/open-feature/go-sdk/openfeature"
)

// hookless is the provider without provider hooks: what the hooks do happens in the evaluations.
type hookless struct{ *Provider }

// ForMultiProvider is the provider as the multi-provider of the Go SDK can use it. Up to version
// 1.21.0 that one neither initializes a provider that has hooks nor forwards its events and
// tracking. This one has no hooks: the values of the edge are added, and exposures recorded, by
// the evaluations themselves. Use it only inside a multi-provider.
func ForMultiProvider(p *Provider) of.FeatureProvider { return hookless{p} }

func (hookless) Hooks() []of.Hook { return nil }

// with adds the values of the edge, which win over those of the application.
func (h hookless) with(flat of.FlattenedContext) of.FlattenedContext {
	merged := of.FlattenedContext{}
	for name, value := range flat {
		merged[name] = value
	}
	for name, value := range h.syncContext() {
		merged[name] = value
	}
	return merged
}

func exposed[T any](h hookless, kind of.Type, flag string, fallback T, flat of.FlattenedContext, got of.GenericResolutionDetail[T]) of.GenericResolutionDetail[T] {
	collector := h.events(got.FlagMetadata["biatecExposure"] == true)
	if collector == nil || got.Error() != nil {
		return got
	}
	targetingKey, _ := flat[of.TargetingKey].(string)
	hook := of.NewHookContext(flag, kind, fallback, of.NewClientMetadata(""), h.Metadata(), of.NewEvaluationContext(targetingKey, flat))
	collector.Exposure(hook, of.InterfaceEvaluationDetails{
		Value:             got.Value,
		EvaluationDetails: of.EvaluationDetails{FlagKey: flag, FlagType: kind, ResolutionDetail: got.ResolutionDetail()},
	})
	return got
}

func (h hookless) BooleanEvaluation(ctx context.Context, flag string, fallback bool, flat of.FlattenedContext) of.BoolResolutionDetail {
	flat = h.with(flat)
	return exposed(h, of.Boolean, flag, fallback, flat, h.Provider.BooleanEvaluation(ctx, flag, fallback, flat))
}

func (h hookless) StringEvaluation(ctx context.Context, flag string, fallback string, flat of.FlattenedContext) of.StringResolutionDetail {
	flat = h.with(flat)
	return exposed(h, of.String, flag, fallback, flat, h.Provider.StringEvaluation(ctx, flag, fallback, flat))
}

func (h hookless) IntEvaluation(ctx context.Context, flag string, fallback int64, flat of.FlattenedContext) of.IntResolutionDetail {
	flat = h.with(flat)
	return exposed(h, of.Int, flag, fallback, flat, h.Provider.IntEvaluation(ctx, flag, fallback, flat))
}

func (h hookless) FloatEvaluation(ctx context.Context, flag string, fallback float64, flat of.FlattenedContext) of.FloatResolutionDetail {
	flat = h.with(flat)
	return exposed(h, of.Float, flag, fallback, flat, h.Provider.FloatEvaluation(ctx, flag, fallback, flat))
}

func (h hookless) ObjectEvaluation(ctx context.Context, flag string, fallback any, flat of.FlattenedContext) of.InterfaceResolutionDetail {
	flat = h.with(flat)
	return exposed(h, of.Object, flag, fallback, flat, h.Provider.ObjectEvaluation(ctx, flag, fallback, flat))
}
