package provider

import (
	"context"
	"slices"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

// The API does not show what is beyond the reach of a token: it answers as if it were not there.
// Before the provider takes that for a deletion, it asks what the token covers. Otherwise a plan
// would create the resource again, and a destroy would report success and leave it in force.

type grant struct {
	Project, Environment *string
	Permissions          []string
}

// reach is what a token has to cover to see a resource.
type reach struct {
	what   string
	covers func(grant) bool
}

func within(scope *string, name string) bool { return scope == nil || *scope == name }

// inProject is for what belongs to a whole project.
func inProject(project string) reach {
	return reach{"the project " + project, func(g grant) bool { return within(g.Project, project) }}
}

// inEnvironment is for what belongs to one environment. An empty one is not known, as after an
// import: then the token has to see them all.
func inEnvironment(project, environment string) reach {
	what := "the environment " + environment + " of the project " + project
	if environment == "" {
		what = "every environment of the project " + project
	}
	return reach{what, func(g grant) bool { return within(g.Project, project) && within(g.Environment, environment) }}
}

// manages is for a role binding: who manages members sees those of their own scope and below.
// Nil stands for all projects or environments.
func manages(project, environment *string) reach {
	covers := func(scope, wanted *string) bool { return scope == nil || wanted != nil && *scope == *wanted }
	return reach{"the scope of the role", func(g grant) bool {
		return slices.Contains(g.Permissions, "members_manage") && covers(g.Project, project) && covers(g.Environment, environment)
	}}
}

// hidden is the error for a resource that the API does not show, when the reason may be the
// reach of the token. It is nil when the token covers it, so that it really is not there.
func hidden(ctx context.Context, client api.Client, wanted reach) error {
	var me struct{ Grants []grant }
	if err := client.Call(ctx, "GET", api.Path("auth", "me"), nil, &me); err != nil {
		return err
	}
	if slices.ContainsFunc(me.Grants, wanted.covers) {
		return nil
	}
	return &api.Error{Status: 403, Message: "The API token cannot see " + wanted.what +
		", so Terraform cannot tell what is there. Use a token that covers it"}
}

// deleted is the outcome of a DELETE: one that is not there is fine, if the token could see it.
func deleted(ctx context.Context, client api.Client, err error, wanted reach) error {
	if api.IsNotFound(err) {
		return hidden(ctx, client, wanted)
	}
	return err
}
