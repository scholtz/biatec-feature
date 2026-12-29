package provider

import (
	"context"
	"regexp"

	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type roleBindings struct{ base }

type roleBindingModel struct {
	ID          types.String `tfsdk:"id"`
	GroupName   types.String `tfsdk:"group_name"`
	UserID      types.String `tfsdk:"user_id"`
	Role        types.String `tfsdk:"role"`
	Project     types.String `tfsdk:"project"`
	Environment types.String `tfsdk:"environment"`
}

type roleBindingRecord struct {
	ID          string  `json:"id"`
	GroupName   *string `json:"group_name"`
	UserID      *string `json:"user_id"`
	Role        string  `json:"role"`
	Project     *string `json:"project"`
	Environment *string `json:"environment"`
}

func (r *roleBindings) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("role_binding", req, resp)
}

func (r *roleBindings) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	optional := func(description string, validators ...validator.String) schema.StringAttribute {
		return schema.StringAttribute{
			Optional: true, Validators: validators, MarkdownDescription: description + " A change creates a new role.",
			PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
		}
	}
	other := func(name string) validator.String {
		return stringvalidator.ExactlyOneOf(path.MatchRoot(name))
	}
	// The server keeps the names of groups in lowercase and without spaces around them.
	plain := regexp.MustCompile(`^[^\s\p{Lu}]([^\p{Lu}]*[^\s\p{Lu}])?$`)
	role := key("`viewer`, `editor`, `approver` or `admin`.")
	role.Validators = []validator.String{stringvalidator.OneOf("viewer", "editor", "approver", "admin")}
	resp.Schema = schema.Schema{
		MarkdownDescription: "A role for a directory group or a person, in the whole organization or limited to a project and an environment. " +
			"Exactly one of `group_name` and `user_id`. Roles that were assigned in the GUI are not touched.",
		Attributes: map[string]schema.Attribute{
			"id": identifier("Id of the role."),
			"group_name": optional("Name of a group of the directory, in lowercase: the `sAMAccountName` of Active Directory, or what your identity provider sends.",
				other("user_id"), stringvalidator.RegexMatches(plain, "has to be lowercase, without spaces around it")),
			"user_id":     optional("Id of a user, as a UUID in lowercase.", other("group_name"), stringvalidator.RegexMatches(lowerUUID, "has to be a UUID in lowercase")),
			"role":        role,
			"project":     optional("Id of a project. Without it the role is valid for all projects."),
			"environment": optional("Key of an environment. Without it the role is valid for all."),
		},
	}
}

func (r *roleBindings) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan roleBindingModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"group_name": plan.GroupName.ValueStringPointer(), "user_id": plan.UserID.ValueStringPointer(), "role": plan.Role.ValueString(),
		"project": plan.Project.ValueStringPointer(), "environment": plan.Environment.ValueStringPointer(),
	}
	var created roleBindingRecord
	if err := r.client.Call(ctx, "POST", "/role-bindings", body, &created); err != nil {
		refused(&resp.Diagnostics, "Role "+plan.Role.ValueString(), err)
		return
	}
	plan.ID = types.StringValue(created.ID)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *roleBindings) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state roleBindingModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var all []roleBindingRecord
	if err := r.client.Call(ctx, "GET", "/role-bindings", nil, &all); err != nil {
		refused(&resp.Diagnostics, "Role "+state.Role.ValueString(), err)
		return
	}
	for _, found := range all {
		if found.ID == state.ID.ValueString() {
			resp.Diagnostics.Append(resp.State.Set(ctx, roleBindingModel{
				ID: state.ID, GroupName: types.StringPointerValue(found.GroupName), UserID: types.StringPointerValue(found.UserID),
				Role: types.StringValue(found.Role), Project: types.StringPointerValue(found.Project),
				Environment: types.StringPointerValue(found.Environment),
			})...)
			return
		}
	}
	// After an import the scope is not known.
	project, environment := state.Project.ValueStringPointer(), state.Environment.ValueStringPointer()
	if state.Role.IsNull() {
		project, environment = nil, nil
	}
	if err := hidden(ctx, r.client, manages(project, environment)); err != nil {
		refused(&resp.Diagnostics, "Role "+state.Role.ValueString(), err)
		return
	}
	resp.State.RemoveResource(ctx)
}

func (r *roleBindings) Update(_ context.Context, _ resource.UpdateRequest, resp *resource.UpdateResponse) {
	resp.Diagnostics.AddError("Not possible", "Every attribute creates a new role. This is a mistake in the provider.")
}

func (r *roleBindings) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state roleBindingModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.Call(ctx, "DELETE", api.Path("role-bindings", state.ID.ValueString()), nil, nil)
	wanted := manages(state.Project.ValueStringPointer(), state.Environment.ValueStringPointer())
	if err := deleted(ctx, r.client, err, wanted); err != nil {
		refused(&resp.Diagnostics, "Role", err)
	}
}

func (r *roleBindings) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	resource.ImportStatePassthroughID(ctx, path.Root("id"), req, resp)
}

var lowerUUID = regexp.MustCompile(`^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`)
