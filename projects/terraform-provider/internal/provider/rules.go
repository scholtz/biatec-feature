package provider

import (
	"encoding/json"
	"fmt"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework-validators/boolvalidator"
	"github.com/hashicorp/terraform-plugin-framework-validators/int64validator"
	"github.com/hashicorp/terraform-plugin-framework-validators/listvalidator"
	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

// What a rule or a segment contains, in the words of the API and of Terraform.

type weightModel struct {
	Variant types.String `tfsdk:"variant"`
	Weight  types.Int64  `tfsdk:"weight"`
}

type serveModel struct {
	Variant    types.String  `tfsdk:"variant"`
	UseDefault types.Bool    `tfsdk:"use_default"`
	Split      []weightModel `tfsdk:"split"`
	BucketBy   types.String  `tfsdk:"bucket_by"`
}

type conditionModel struct {
	Attribute types.String         `tfsdk:"attribute"`
	Operator  types.String         `tfsdk:"operator"`
	Values    jsontypes.Normalized `tfsdk:"values"`
}

type ruleModel struct {
	Name       types.String     `tfsdk:"name"`
	Match      types.String     `tfsdk:"match"`
	Conditions []conditionModel `tfsdk:"conditions"`
	Serve      serveModel       `tfsdk:"serve"`
}

type weightJSON struct {
	Variant string `json:"variant"`
	Weight  int64  `json:"weight"`
}

// serveJSON is one of three: a variant, the default of the application (`variant: null`),
// or a split. The API tells a null from a missing variant, and Terraform cannot.
type serveJSON struct {
	Variant  *string
	Default  bool
	Split    []weightJSON
	BucketBy *string
}

func (s serveJSON) MarshalJSON() ([]byte, error) {
	switch {
	case s.Split != nil:
		return json.Marshal(map[string]any{"split": s.Split, "bucket_by": s.BucketBy})
	case s.Default:
		return []byte(`{"variant":null}`), nil
	case s.Variant != nil:
		return json.Marshal(map[string]any{"variant": *s.Variant})
	}
	return nil, fmt.Errorf("neither a variant nor a split")
}

func (s *serveJSON) UnmarshalJSON(data []byte) error {
	var parts struct {
		Variant  *string      `json:"variant"`
		Split    []weightJSON `json:"split"`
		BucketBy *string      `json:"bucket_by"`
	}
	if err := json.Unmarshal(data, &parts); err != nil {
		return err
	}
	*s = serveJSON{Variant: parts.Variant, Split: parts.Split, BucketBy: parts.BucketBy}
	s.Default = parts.Variant == nil && parts.Split == nil
	return nil
}

type conditionJSON struct {
	Attribute string          `json:"attribute"`
	Operator  string          `json:"operator"`
	Values    json.RawMessage `json:"values"`
}

type ruleJSON struct {
	Name       string          `json:"name"`
	Match      string          `json:"match"`
	Conditions []conditionJSON `json:"conditions"`
	Serve      serveJSON       `json:"serve"`
}

func (m serveModel) json() serveJSON {
	switch {
	case m.Split != nil:
		var split []weightJSON
		for _, w := range m.Split {
			split = append(split, weightJSON{w.Variant.ValueString(), w.Weight.ValueInt64()})
		}
		return serveJSON{Split: split, BucketBy: m.BucketBy.ValueStringPointer()}
	case m.UseDefault.ValueBool():
		return serveJSON{Default: true}
	}
	return serveJSON{Variant: m.Variant.ValueStringPointer()}
}

func serveFrom(s serveJSON) serveModel {
	m := serveModel{Variant: types.StringPointerValue(s.Variant), UseDefault: types.BoolNull(), BucketBy: types.StringNull()}
	if s.Default {
		m.UseDefault = types.BoolValue(true)
	}
	if s.Split != nil {
		for _, w := range s.Split {
			m.Split = append(m.Split, weightModel{types.StringValue(w.Variant), types.Int64Value(w.Weight)})
		}
		if s.BucketBy != nil && *s.BucketBy != "" {
			m.BucketBy = types.StringValue(*s.BucketBy)
		}
	}
	return m
}

func conditionsJSON(from []conditionModel) []conditionJSON {
	out := make([]conditionJSON, 0, len(from))
	for _, c := range from {
		out = append(out, conditionJSON{c.Attribute.ValueString(), c.Operator.ValueString(), json.RawMessage(c.Values.ValueString())})
	}
	return out
}

func conditionsFrom(from []conditionJSON) []conditionModel {
	var out []conditionModel
	for _, c := range from {
		out = append(out, conditionModel{types.StringValue(c.Attribute), types.StringValue(c.Operator), jsontypes.NewNormalizedValue(string(c.Values))})
	}
	return out
}

var operators = []string{
	"one_of", "not_one_of", "contains", "not_contains", "starts_with", "ends_with", "greater_than", "greater_or_equal",
	"less_than", "less_or_equal", "semver_equal", "semver_greater", "semver_greater_or_equal", "semver_less",
	"semver_less_or_equal", "before", "after", "exists", "not_exists", "in_segment", "not_in_segment",
}

func conditionsSchema(what string) schema.ListNestedAttribute {
	return schema.ListNestedAttribute{
		Required:            true,
		MarkdownDescription: what,
		Validators:          []validator.List{listvalidator.SizeAtLeast(1)},
		NestedObject: schema.NestedAttributeObject{Attributes: map[string]schema.Attribute{
			"attribute": text("Name in the evaluation context, `a.b` for nested values. Not used by `in_segment` and `not_in_segment`."),
			"operator": schema.StringAttribute{
				Required: true, Validators: []validator.String{stringvalidator.OneOf(operators...)},
				MarkdownDescription: "One of " + fmt.Sprint(operators) + ".",
			},
			"values": schema.StringAttribute{
				Required: true, CustomType: jsontypes.NormalizedType{},
				MarkdownDescription: "A JSON list, such as `jsonencode([\"@example.com\"])`. The condition holds if it holds for any value. Use `jsonencode([])` for `exists`. " +
					"Values are used as written: `5` is not `5.0`.",
			},
		}},
	}
}

func matchSchema() schema.StringAttribute {
	return schema.StringAttribute{
		Optional: true, Computed: true, Default: stringdefault.StaticString("all"),
		Validators:          []validator.String{stringvalidator.OneOf("all", "any")},
		MarkdownDescription: "`all` (default): every condition has to hold. `any`: one is enough.",
	}
}

func serveSchema(what string) schema.SingleNestedAttribute {
	one := func(others ...string) []validator.String {
		var paths []path.Expression
		for _, other := range others {
			paths = append(paths, path.MatchRelative().AtParent().AtName(other))
		}
		return []validator.String{stringvalidator.ExactlyOneOf(paths...)}
	}
	return schema.SingleNestedAttribute{
		Required:            true,
		MarkdownDescription: what + " Exactly one of `variant`, `use_default` and `split`.",
		Attributes: map[string]schema.Attribute{
			"variant": schema.StringAttribute{
				Optional: true, Validators: one("use_default", "split"),
				MarkdownDescription: "Name of a variant of the flag.",
			},
			"use_default": schema.BoolAttribute{
				Optional:            true,
				Validators:          []validator.Bool{boolvalidator.Equals(true)},
				MarkdownDescription: "`true`: applications use the default in their own code. This is not the same as no `variant`.",
			},
			"split": schema.ListNestedAttribute{
				Optional:   true,
				Validators: []validator.List{listvalidator.SizeAtLeast(1)},
				NestedObject: schema.NestedAttributeObject{Attributes: map[string]schema.Attribute{
					"variant": schema.StringAttribute{Required: true},
					"weight": schema.Int64Attribute{
						Required: true, Validators: []validator.Int64{int64validator.Between(0, 100_000)},
						MarkdownDescription: "Thousandths of a percent. All weights add up to 100000.",
					},
				}},
				MarkdownDescription: "Shares of the variants.",
			},
			"bucket_by": schema.StringAttribute{
				Optional: true,
				Validators: []validator.String{
					stringvalidator.LengthAtLeast(1),
					stringvalidator.AlsoRequires(path.MatchRelative().AtParent().AtName("split")),
				},
				MarkdownDescription: "Attribute that is kept together with a `split`. By default the targeting key.",
			},
		},
	}
}
