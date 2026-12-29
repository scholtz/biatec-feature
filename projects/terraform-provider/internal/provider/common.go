package provider

import (
	"context"
	"encoding/json"
	"fmt"
	"strconv"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

// base is the part that all resources share.
type base struct {
	client api.Client
}

func (b *base) metadata(name string, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_" + name
}

func (b *base) Configure(_ context.Context, req resource.ConfigureRequest, resp *resource.ConfigureResponse) {
	// Terraform also asks for this before it has configured the provider.
	if req.ProviderData == nil {
		return
	}
	client, ok := req.ProviderData.(api.Client)
	if !ok {
		resp.Diagnostics.AddError("Wrong client", fmt.Sprintf("%T is not a client. This is a mistake in the provider.", req.ProviderData))
		return
	}
	b.client = client
}

// refused explains what to do about an answer of the API.
func refused(diagnostics *diag.Diagnostics, what string, err error) {
	switch {
	case api.NeedsApproval(err):
		diagnostics.AddError("A protected environment needs approval", what+": "+err.Error()+
			"\n\nThis change affects a protected environment, so a second person has to approve it. The provider does not "+
			"open a change request, because the state would then describe something that is not in force. Make the change "+
			"in the GUI, and run the plan again after the approval.")
	case api.IsOutdated(err):
		diagnostics.AddError("Changed by somebody else", what+": "+err.Error()+
			"\n\nSomebody has changed this since the plan was made. Run the plan again to see the difference.")
	default:
		diagnostics.AddError("Biatec Feature refuses the request", what+": "+err.Error())
	}
}

func key(description string) schema.StringAttribute {
	return schema.StringAttribute{
		Required:            true,
		MarkdownDescription: description + " A change creates a new one.",
		PlanModifiers:       []planmodifier.String{stringplanmodifier.RequiresReplace()},
	}
}

func identifier(description string) schema.StringAttribute {
	return schema.StringAttribute{
		Computed:            true,
		MarkdownDescription: description,
		PlanModifiers:       []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
	}
}

func text(description string) schema.StringAttribute {
	return schema.StringAttribute{
		Optional:            true,
		Computed:            true,
		Default:             stringdefault.StaticString(""),
		MarkdownDescription: description,
	}
}

// hidden is the error for a resource that the API does not show, when the reason may be that
// the token cannot see the environment. Without it a plan would take the resource for deleted
// and create it again. An empty environment stands for one that is not known, as after an
// import: then the token has to see them all. It is nil when the token can see it.
func hidden(ctx context.Context, client api.Client, project, environment string) error {
	var me struct {
		Grants []struct{ Project, Environment *string }
	}
	if err := client.Call(ctx, "GET", api.Path("me"), nil, &me); err != nil {
		return err
	}
	for _, grant := range me.Grants {
		if (grant.Project == nil || *grant.Project == project) &&
			(grant.Environment == nil || *grant.Environment == environment) {
			return nil
		}
	}
	what := "the environment " + environment
	if environment == "" {
		what = "every environment of the project " + project
	}
	return &api.Error{Status: 403, Message: "The API token cannot see " + what +
		", so Terraform cannot tell whether the resource still exists. Use a token that covers it"}
}

// parts splits the id of an import into the attributes with these names. The last one
// may contain the separator.
func parts(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse, names ...string) {
	values := strings.SplitN(req.ID, "/", len(names))
	if len(values) != len(names) || strings.Contains("/"+req.ID+"/", "//") {
		resp.Diagnostics.AddError("Wrong id", "It has to be "+strings.Join(names, "/")+".")
		return
	}
	for i, name := range names {
		resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root(name), values[i])...)
	}
}

// Version of a flag or segment that was read. It is not an attribute, because then each
// plan would show it.
const versionKey = "version"

type private interface {
	SetKey(ctx context.Context, key string, value []byte) diag.Diagnostics
}

func remember(ctx context.Context, state private, number int64) diag.Diagnostics {
	return state.SetKey(ctx, versionKey, []byte(strconv.FormatInt(number, 10)))
}

type known interface {
	GetKey(ctx context.Context, key string) ([]byte, diag.Diagnostics)
}

func recall(ctx context.Context, state known, diagnostics *diag.Diagnostics) string {
	value, found := state.GetKey(ctx, versionKey)
	diagnostics.Append(found...)
	if len(value) == 0 && !diagnostics.HasError() {
		diagnostics.AddError("No version in the state", "Run the plan again without -refresh=false.")
	}
	return "?version=" + string(value)
}

// written is the version after a change of ours. If the server already has a later one,
// somebody else was quick, and the next change has to notice that.
func written(before string, now int64) int64 {
	sent, err := strconv.ParseInt(strings.TrimPrefix(before, "?version="), 10, 64)
	if err == nil && now > sent+1 {
		return sent + 1
	}
	return now
}

func raw(values map[string]jsontypes.Normalized) map[string]json.RawMessage {
	out := make(map[string]json.RawMessage, len(values))
	for name, value := range values {
		out[name] = json.RawMessage(value.ValueString())
	}
	return out
}

func normalized(values map[string]json.RawMessage) map[string]jsontypes.Normalized {
	out := make(map[string]jsontypes.Normalized, len(values))
	for name, value := range values {
		out[name] = jsontypes.NewNormalizedValue(string(value))
	}
	return out
}

func version(number int64) string { return strconv.FormatInt(number, 10) }

func nonNil(values []string) []string {
	if values == nil {
		return []string{}
	}
	return values
}

type diagnosticError diag.Diagnostics

func (d diagnosticError) Error() string {
	text := ""
	for _, e := range diag.Diagnostics(d).Errors() {
		text += e.Summary() + ": " + e.Detail() + " "
	}
	return strings.TrimSpace(text)
}
