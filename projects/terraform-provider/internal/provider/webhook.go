package provider

import (
	"context"
	"regexp"

	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/setdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type webhooks struct{ base }

type webhookModel struct {
	ID       types.String `tfsdk:"id"`
	Name     types.String `tfsdk:"name"`
	URL      types.String `tfsdk:"url"`
	Events   types.Set    `tfsdk:"events"`
	Projects types.Set    `tfsdk:"projects"`
	Enabled  types.Bool   `tfsdk:"enabled"`
	Secret   types.String `tfsdk:"secret"`
}

type webhookRecord struct {
	ID       string   `json:"id"`
	Name     string   `json:"name"`
	URL      string   `json:"url"`
	Events   []string `json:"events"`
	Projects []string `json:"projects"`
	Enabled  bool     `json:"enabled"`
}

func (r *webhooks) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("webhook", req, resp)
}

func (r *webhooks) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	plain := stringvalidator.RegexMatches(regexp.MustCompile(`^\S(.*\S)?$`), "has to be without spaces at the start or the end")
	empty := setdefault.StaticValue(types.SetValueMust(types.StringType, nil))
	resp.Schema = schema.Schema{
		MarkdownDescription: "A receiver that gets a signed message for each change, in the format of Standard Webhooks. The secret that signs them " +
			"is returned once and stays in the state of Terraform: protect it. After an import it has no `secret`.",
		Attributes: map[string]schema.Attribute{
			"id":   identifier("Id of the webhook."),
			"name": schema.StringAttribute{Required: true, Validators: []validator.String{plain}, MarkdownDescription: "Name in the GUI."},
			"url": schema.StringAttribute{
				Required: true, Sensitive: true, Validators: []validator.String{plain},
				MarkdownDescription: "Address that gets a POST request for each change. It has to start with `https://`. " +
					"The rest of an address can be a secret, so it is not shown.",
			},
			"events": schema.SetAttribute{
				ElementType: types.StringType, Optional: true, Computed: true, Default: empty,
				MarkdownDescription: "Kinds of changes, such as `flag` or `change_request`. Empty: all.",
			},
			"projects": schema.SetAttribute{
				ElementType: types.StringType, Optional: true, Computed: true, Default: empty,
				MarkdownDescription: "Ids of projects. Empty: all, and changes that belong to no project.",
			},
			"enabled": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				MarkdownDescription: "Changes are not kept for a webhook that is turned off.",
			},
			"secret": schema.StringAttribute{
				Computed: true, Sensitive: true,
				PlanModifiers:       []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
				MarkdownDescription: "The signing key, which the receiver uses to check each message.",
			},
		},
	}
}

func (m webhookModel) body(ctx context.Context) (map[string]any, error) {
	var events, projects []string
	diagnostics := m.Events.ElementsAs(ctx, &events, false)
	diagnostics.Append(m.Projects.ElementsAs(ctx, &projects, false)...)
	if diagnostics.HasError() {
		return nil, diagnosticError(diagnostics)
	}
	return map[string]any{"name": m.Name.ValueString(), "url": m.URL.ValueString(), "events": nonNil(events), "projects": nonNil(projects)}, nil
}

func (r *webhooks) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan webhookModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	body, err := plan.body(ctx)
	if err != nil {
		resp.Diagnostics.AddError("Wrong values", err.Error())
	}
	if resp.Diagnostics.HasError() {
		return
	}
	var created struct{ ID, Secret string }
	if err := r.client.Call(ctx, "POST", "/webhooks", body, &created); err != nil {
		refused(&resp.Diagnostics, "Webhook "+plan.Name.ValueString(), err)
		return
	}
	plan.ID, plan.Secret = types.StringValue(created.ID), types.StringValue(created.Secret)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
	if !plan.Enabled.ValueBool() {
		if err := r.client.Call(ctx, "PATCH", api.Path("webhooks", created.ID), map[string]bool{"enabled": false}, nil); err != nil {
			refused(&resp.Diagnostics, "Webhook "+plan.Name.ValueString(), err)
		}
	}
}

func (r *webhooks) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state webhookModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var all []webhookRecord
	if err := r.client.Call(ctx, "GET", "/webhooks", nil, &all); err != nil {
		refused(&resp.Diagnostics, "Webhook "+state.Name.ValueString(), err)
		return
	}
	for _, found := range all {
		if found.ID != state.ID.ValueString() {
			continue
		}
		events, problems := types.SetValueFrom(ctx, types.StringType, nonNil(found.Events))
		resp.Diagnostics.Append(problems...)
		projects, problems := types.SetValueFrom(ctx, types.StringType, nonNil(found.Projects))
		resp.Diagnostics.Append(problems...)
		resp.Diagnostics.Append(resp.State.Set(ctx, webhookModel{
			state.ID, types.StringValue(found.Name), types.StringValue(found.URL), events, projects, types.BoolValue(found.Enabled), state.Secret,
		})...)
		return
	}
	wanted, diagnostics := webhookReach(ctx, state.Projects)
	resp.Diagnostics.Append(diagnostics...)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := hidden(ctx, r.client, wanted); err != nil {
		refused(&resp.Diagnostics, "Webhook "+state.Name.ValueString(), err)
		return
	}
	resp.State.RemoveResource(ctx)
}

// webhookReach is what a token has to cover to see a webhook. A webhook belongs to an
// organization, which only the projects that it is limited to name. One without them cannot be
// told apart between organizations.
func webhookReach(ctx context.Context, projects types.Set) (reach, diag.Diagnostics) {
	var names []string
	var diagnostics diag.Diagnostics
	if !projects.IsNull() && !projects.IsUnknown() {
		diagnostics = projects.ElementsAs(ctx, &names, false)
	}
	wanted := reach{what: "the webhook", covers: func(grant) bool { return true }}
	if len(names) > 0 {
		wanted.project = names[0]
	}
	return wanted, diagnostics
}

func (r *webhooks) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan webhookModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	body, err := plan.body(ctx)
	if err != nil {
		resp.Diagnostics.AddError("Wrong values", err.Error())
	}
	if resp.Diagnostics.HasError() {
		return
	}
	var state webhookModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	// Turning a webhook off is a cheaper action on the server when it is the only change.
	if plan.Name.Equal(state.Name) && plan.URL.Equal(state.URL) && plan.Events.Equal(state.Events) && plan.Projects.Equal(state.Projects) {
		body = map[string]any{}
	}
	if plan.Secret.IsUnknown() {
		plan.Secret = state.Secret // null after an import
	}
	body["enabled"] = plan.Enabled.ValueBool()
	if err := r.client.Call(ctx, "PATCH", api.Path("webhooks", plan.ID.ValueString()), body, nil); err != nil {
		refused(&resp.Diagnostics, "Webhook "+plan.Name.ValueString(), err)
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *webhooks) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state webhookModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	wanted, diagnostics := webhookReach(ctx, state.Projects)
	resp.Diagnostics.Append(diagnostics...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.Call(ctx, "DELETE", api.Path("webhooks", state.ID.ValueString()), nil, nil)
	if err := deleted(ctx, r.client, err, wanted); err != nil {
		refused(&resp.Diagnostics, "Webhook "+state.Name.ValueString(), err)
	}
}

func (r *webhooks) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	resource.ImportStatePassthroughID(ctx, path.Root("id"), req, resp)
}
