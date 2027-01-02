const chart = 'oci://ghcr.io/scholtz/biatec-feature/charts';
/** The released version of the images in the commands. A test compares it with the charts. */
export const version = '1.1.0';

export const samples: Record<string, string> = {
  localedge: `# EDGE_KEY: the key that you have created under Environments.
# In the examples of this page, http://biatec-feature-edge.production is then http://localhost:8090.
docker run -d --name biatec-feature-edge --network biatec-feature --restart unless-stopped \\
  -p 127.0.0.1:8090:8080 -e EDGE_KEY='bfe_…' -e UPSTREAM_URL=http://control-plane:9090 \\
  ghcr.io/scholtz/biatec-feature/edge:${version}`,
  provider: `OpenFeature.setProvider(new OFREPProvider({
  baseUrl: 'http://biatec-feature-edge',
  headers: [['Authorization', \`Bearer \${key}\`]],
}));

// The rest of your code stays as it is.
await client.getBooleanValue('new-checkout', false, user);`,
  install: `kubectl create namespace feature
kubectl -n feature create secret generic biatec-feature \\
  --from-literal=DATABASE_URL='postgres://user:password@host/feature?sslmode=verify-full' \\
  --from-literal=BOOTSTRAP_ADMIN_PASSWORD="$(openssl rand -base64 24)"

helm install biatec-feature ${chart}/biatec-feature -n feature \\
  --set existingSecret=biatec-feature \\
  --set ingress.enabled=true,ingress.host=feature.example.com,ingress.tlsSecret=feature-tls`,
  edge: `kubectl -n production create secret generic biatec-feature-edge \\
  --from-literal=EDGE_KEY='bfe_…'

# Chart 1.1 or later.
helm install biatec-feature-edge ${chart}/biatec-feature -n production \\
  --set controlPlane.enabled=false,edge.enabled=true \\
  --set edge.existingSecret=biatec-feature-edge \\
  --set edge.upstream.url=http://biatec-feature-control-plane.feature:9090`,
  directory: `controlPlane:
  adminGroup: Feature-Admins
ldap:
  url: ldaps://dc.example.com
  bindDN: CN=svc-feature,OU=Service Accounts,DC=example,DC=com
  baseDN: DC=example,DC=com
  caConfigMap: company-ca   # key ca.crt, only for a private CA`,
  curl: `curl -X POST "http://biatec-feature-edge.production/ofrep/v1/evaluate/flags/new-checkout" \\
  -H "Authorization: Bearer $FEATURE_KEY" -H 'Content-Type: application/json' \\
  -d '{"context": {"targetingKey": "user-1", "email": "eva@example.com"}}'`,
  logic: `{ "if": [ { "==": [ { "var": "plan" }, "beta" ] }, "on", null ] }`,
  token: `curl -X PATCH "https://feature.example.com/api/v1/projects/shop/flags/new-checkout?version=1" \\
  -H "Authorization: Bearer bft_…" -H 'Content-Type: application/json' \\
  -d '{"owner": "Team shop"}'`,
  mcp: `claude mcp add --transport http biatec-feature https://feature.example.com/api/v1/mcp \\
  --header "Authorization: Bearer bft_…"`,
  mcpfile: `{
  "mcpServers": {
    "biatec-feature": {
      "type": "http",
      "url": "https://feature.example.com/api/v1/mcp",
      "headers": { "Authorization": "Bearer \${BIATEC_FEATURE_MCP_TOKEN}" }
    }
  }
}`,
  webhook: `{
  "type": "flag.configure",
  "timestamp": "2026-12-26T08:15:30+00:00",
  "data": {
    "organization": "default",
    "project": "shop",
    "environment": "production",
    "target": "new-checkout",
    "actor": "eva (local)"
  }
}`,
};

/** One sample in several variants, shown as tabs. The same label stays chosen on the whole page. */
export const tabbed: Record<string, Record<string, string>> = {
  /** Each was run with the released images. */
  database: {
    'PostgreSQL': `# To remove it again, or to try another database (the data stays in its volume):
# docker rm -f biatec-feature-edge biatec-feature-admin-ui biatec-feature-control-plane \\
#   biatec-feature-database && docker network rm biatec-feature

docker network create biatec-feature

docker run -d --name biatec-feature-database --network biatec-feature --network-alias database --restart unless-stopped \\
  -e POSTGRES_PASSWORD=local-only-password -e POSTGRES_DB=feature \\
  -v biatec-feature-db-postgres:/var/lib/postgresql/data postgres:17-alpine

docker run -d --name biatec-feature-control-plane --network biatec-feature --network-alias control-plane --restart unless-stopped \\
  -e DATABASE_URL='postgres://postgres:local-only-password@database/feature' \\
  -e BOOTSTRAP_ADMIN_PASSWORD=local-only-password \\
  -e PUBLIC_URL=http://localhost:8080 -e COOKIE_SECURE=false \\
  ghcr.io/scholtz/biatec-feature/control-plane:${version}

docker run -d --name biatec-feature-admin-ui --network biatec-feature --network-alias admin-ui --restart unless-stopped \\
  -p 127.0.0.1:8080:8080 -e API_UPSTREAM=control-plane:8080 \\
  ghcr.io/scholtz/biatec-feature/admin-ui:${version}`,
    'MySQL': `# To remove it again, or to try another database (the data stays in its volume):
# docker rm -f biatec-feature-edge biatec-feature-admin-ui biatec-feature-control-plane \\
#   biatec-feature-database && docker network rm biatec-feature

docker network create biatec-feature

docker run -d --name biatec-feature-database --network biatec-feature --network-alias database --restart unless-stopped \\
  -e MYSQL_ROOT_PASSWORD=local-only-password -e MYSQL_DATABASE=feature \\
  -v biatec-feature-db-mysql:/var/lib/mysql mysql:8.4

docker run -d --name biatec-feature-control-plane --network biatec-feature --network-alias control-plane --restart unless-stopped \\
  -e DATABASE_URL='mysql://root:local-only-password@database/feature' \\
  -e BOOTSTRAP_ADMIN_PASSWORD=local-only-password \\
  -e PUBLIC_URL=http://localhost:8080 -e COOKIE_SECURE=false \\
  ghcr.io/scholtz/biatec-feature/control-plane:${version}

docker run -d --name biatec-feature-admin-ui --network biatec-feature --network-alias admin-ui --restart unless-stopped \\
  -p 127.0.0.1:8080:8080 -e API_UPSTREAM=control-plane:8080 \\
  ghcr.io/scholtz/biatec-feature/admin-ui:${version}`,
    'SQL Server': `# ACCEPT_EULA=Y accepts the licence of Microsoft: https://go.microsoft.com/fwlink/?linkid=857698
# The default edition, Developer, is free for development and tests only.

# To remove it again, or to try another database (the data stays in its volume):
# docker rm -f biatec-feature-edge biatec-feature-admin-ui biatec-feature-control-plane \\
#   biatec-feature-database && docker network rm biatec-feature

docker network create biatec-feature

docker run -d --name biatec-feature-database --network biatec-feature --network-alias database --restart unless-stopped \\
  -e ACCEPT_EULA=Y -e MSSQL_SA_PASSWORD='Local-only-password1' \\
  -v biatec-feature-db-mssql:/var/opt/mssql mcr.microsoft.com/mssql/server:2022-latest

# The database is created once the server answers. If this goes on for more than a minute,
# see: docker logs biatec-feature-database. The two slashes are for Git Bash on Windows.
until docker exec biatec-feature-database //opt/mssql-tools18/bin/sqlcmd -C -b -S localhost -U sa -P 'Local-only-password1' \\
  -Q "if db_id('feature') is null create database feature; if (select is_read_committed_snapshot_on from sys.databases where name='feature') = 0 alter database feature set read_committed_snapshot on"; do sleep 3; done

docker run -d --name biatec-feature-control-plane --network biatec-feature --network-alias control-plane --restart unless-stopped \\
  -e DATABASE_URL='mssql://sa:Local-only-password1@database:1433/feature?trustServerCertificate=true' \\
  -e BOOTSTRAP_ADMIN_PASSWORD=local-only-password \\
  -e PUBLIC_URL=http://localhost:8080 -e COOKIE_SECURE=false \\
  ghcr.io/scholtz/biatec-feature/control-plane:${version}

docker run -d --name biatec-feature-admin-ui --network biatec-feature --network-alias admin-ui --restart unless-stopped \\
  -p 127.0.0.1:8080:8080 -e API_UPSTREAM=control-plane:8080 \\
  ghcr.io/scholtz/biatec-feature/admin-ui:${version}`,
  },
  /** Each was run against an edge. */
  sdk: {
    'JavaScript': `// npm install @openfeature/server-sdk @openfeature/ofrep-provider @openfeature/core

import { OpenFeature } from '@openfeature/server-sdk';
import { OFREPProvider } from '@openfeature/ofrep-provider';

await OpenFeature.setProviderAndWait(new OFREPProvider({
  baseUrl: 'http://biatec-feature-edge.production',
  headers: [['Authorization', \`Bearer \${process.env.FEATURE_KEY}\`]],
}));

const client = OpenFeature.getClient();
const enabled = await client.getBooleanValue('new-checkout', false, { targetingKey: 'user-1' });
console.log(enabled);`,
    'TypeScript': `// npm install @openfeature/server-sdk @openfeature/ofrep-provider @openfeature/core

import { OpenFeature, type EvaluationContext } from '@openfeature/server-sdk';
import { OFREPProvider } from '@openfeature/ofrep-provider';

await OpenFeature.setProviderAndWait(new OFREPProvider({
  baseUrl: 'http://biatec-feature-edge.production',
  headers: [['Authorization', \`Bearer \${process.env.FEATURE_KEY}\`]],
}));

const client = OpenFeature.getClient();
const context: EvaluationContext = { targetingKey: 'user-1' };
const enabled: boolean = await client.getBooleanValue('new-checkout', false, context);
console.log(enabled);`,
    '.NET': `// dotnet add package OpenFeature
// dotnet add package OpenFeature.Providers.Ofrep

using OpenFeature;
using OpenFeature.Model;
using OpenFeature.Providers.Ofrep;
using OpenFeature.Providers.Ofrep.Configuration;

var options = new OfrepOptions("http://biatec-feature-edge.production");
options.Headers["Authorization"] = $"Bearer {Environment.GetEnvironmentVariable("FEATURE_KEY")}";
await Api.Instance.SetProviderAsync(new OfrepProvider(options));

var client = Api.Instance.GetClient();
var context = EvaluationContext.Builder().SetTargetingKey("user-1").Build();
Console.WriteLine(await client.GetBooleanValueAsync("new-checkout", false, context));`,
    'Java': `// Maven: dev.openfeature:sdk and dev.openfeature.contrib.providers:ofrep

import com.google.common.collect.ImmutableList;
import com.google.common.collect.ImmutableMap;
import dev.openfeature.contrib.providers.ofrep.OfrepProvider;
import dev.openfeature.contrib.providers.ofrep.OfrepProviderOptions;
import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.OpenFeatureAPI;

public class App {
    public static void main(String[] args) throws Exception {
        OfrepProviderOptions options = OfrepProviderOptions.builder()
                .baseUrl("http://biatec-feature-edge.production")
                .headers(ImmutableMap.of("Authorization",
                        ImmutableList.of("Bearer " + System.getenv("FEATURE_KEY"))))
                .build();
        OpenFeatureAPI api = OpenFeatureAPI.getInstance();
        api.setProviderAndWait(OfrepProvider.constructProvider(options));

        Client client = api.getClient();
        System.out.println(client.getBooleanValue("new-checkout", false, new ImmutableContext("user-1")));
        api.shutdown();
    }
}`,
    'Go': `// go get github.com/open-feature/go-sdk github.com/open-feature/go-sdk-contrib/providers/ofrep

package main

import (
	"context"
	"fmt"
	"os"

	"github.com/open-feature/go-sdk-contrib/providers/ofrep"
	"github.com/open-feature/go-sdk/openfeature"
)

func main() {
	provider := ofrep.NewProvider("http://biatec-feature-edge.production",
		ofrep.WithBearerToken(os.Getenv("FEATURE_KEY")))
	if err := openfeature.SetProviderAndWait(provider); err != nil {
		panic(err)
	}

	client := openfeature.NewDefaultClient()
	enabled, err := client.BooleanValue(context.Background(), "new-checkout", false,
		openfeature.NewEvaluationContext("user-1", nil))
	fmt.Println(enabled, err)
}`,
    'Python': `# pip install openfeature-sdk openfeature-provider-ofrep

import os

from openfeature import api
from openfeature.contrib.provider.ofrep import OFREPProvider
from openfeature.evaluation_context import EvaluationContext

api.set_provider(OFREPProvider(
    "http://biatec-feature-edge.production",
    headers_factory=lambda: {"Authorization": f"Bearer {os.environ['FEATURE_KEY']}"},
))

client = api.get_client()
print(client.get_boolean_value("new-checkout", False, EvaluationContext("user-1")))`,
    'Rust': `// cargo add open-feature open-feature-ofrep reqwest tokio --features tokio/macros,tokio/rt-multi-thread

use open_feature::{EvaluationContext, OpenFeature};
use open_feature_ofrep::{OfrepOptions, OfrepProvider};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut headers = HeaderMap::new();
    let key = std::env::var("FEATURE_KEY")?;
    headers.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {key}"))?);
    let provider = OfrepProvider::new(OfrepOptions {
        base_url: "http://biatec-feature-edge.production".into(),
        headers,
        ..Default::default()
    })
    .await?;

    let mut api = OpenFeature::singleton_mut().await;
    api.set_provider(provider).await;
    let client = api.create_client();

    let context = EvaluationContext::default().with_targeting_key("user-1");
    let enabled = client.get_bool_value("new-checkout", Some(&context), None).await.unwrap_or(false);
    println!("{enabled}");
    Ok(())
}`,
  },
  /** Metrics of experiments and guarded rollouts. */
  events: {
    'JavaScript': `// A Node.js server. In a browser, use @openfeature/web-sdk and a client key.
import { OpenFeature } from '@openfeature/server-sdk';
import { FeatureEvents } from '@biatec/feature-events';

const events = new FeatureEvents({ baseUrl: 'http://biatec-feature-edge.production', key: process.env.FEATURE_KEY });
OpenFeature.addHooks(events.hook);

// Something that the experiment measures.
events.track('purchase', 'user-1');

// Sends what is still waiting when a script ends. A server calls events.close() when it stops.
process.once('beforeExit', () => events.close());`,
    '.NET': `using System.Net.Http.Headers;
using System.Net.Http.Json;

// The edge records what it evaluates over OFREP itself: report only what you measure.
using var http = new HttpClient();
http.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue(
    "Bearer", Environment.GetEnvironmentVariable("FEATURE_KEY"));
var response = await http.PostAsJsonAsync("http://biatec-feature-edge.production/v1/events",
    new { metrics = new[] { new { name = "purchase", targetingKey = "user-1", value = 1 } } });
Console.WriteLine(response.EnsureSuccessStatusCode().StatusCode);`,
    'Java': `import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;

public class App {
    public static void main(String[] args) throws Exception {
        // The edge records what it evaluates over OFREP itself: report only what you measure.
        var event = """
                {"metrics": [{"name": "purchase", "targetingKey": "user-1", "value": 1}]}""";
        var request = HttpRequest.newBuilder(URI.create("http://biatec-feature-edge.production/v1/events"))
                .header("Authorization", "Bearer " + System.getenv("FEATURE_KEY"))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(event))
                .build();
        var response = HttpClient.newHttpClient().send(request, HttpResponse.BodyHandlers.discarding());
        System.out.println(response.statusCode());
    }
}`,
    'Go': `package main

import (
	"fmt"
	"net/http"
	"os"
	"strings"
)

func main() {
	// The edge records what it evaluates over OFREP itself: report only what you measure.
	event := \`{"metrics": [{"name": "purchase", "targetingKey": "user-1", "value": 1}]}\`
	request, err := http.NewRequest("POST", "http://biatec-feature-edge.production/v1/events",
		strings.NewReader(event))
	if err != nil {
		panic(err)
	}
	request.Header.Set("Authorization", "Bearer "+os.Getenv("FEATURE_KEY"))
	request.Header.Set("Content-Type", "application/json")

	response, err := http.DefaultClient.Do(request)
	if err != nil {
		panic(err)
	}
	defer response.Body.Close()
	fmt.Println(response.Status)
}`,
    'Python': `import json
import os
import urllib.request

# The edge records what it evaluates over OFREP itself: report only what you measure.
event = {"metrics": [{"name": "purchase", "targetingKey": "user-1", "value": 1}]}
urllib.request.urlopen(urllib.request.Request(
    "http://biatec-feature-edge.production/v1/events",
    data=json.dumps(event).encode(),
    headers={"Authorization": f"Bearer {os.environ['FEATURE_KEY']}", "Content-Type": "application/json"},
))`,
    'Rust': `// cargo add reqwest tokio --features tokio/macros,tokio/rt-multi-thread

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The edge records what it evaluates over OFREP itself: report only what you measure.
    let event = r#"{"metrics": [{"name": "purchase", "targetingKey": "user-1", "value": 1}]}"#;
    let response = reqwest::Client::new()
        .post("http://biatec-feature-edge.production/v1/events")
        .bearer_auth(std::env::var("FEATURE_KEY")?)
        .header("Content-Type", "application/json")
        .body(event)
        .send()
        .await?
        .error_for_status()?;
    println!("{}", response.status());
    Ok(())
}`,
    'curl': `curl -X POST "http://biatec-feature-edge.production/v1/events" \\
  -H "Authorization: Bearer $FEATURE_KEY" -H 'Content-Type: application/json' \\
  -d '{"metrics": [{"name": "purchase", "targetingKey": "user-1", "value": 1}]}'`,
  },
  /** Signatures of webhooks, with the Standard Webhooks library of each language. */
  verify: {
    'JavaScript': `// npm install standardwebhooks
import { Webhook } from 'standardwebhooks';

const webhook = new Webhook(process.env.WEBHOOK_SECRET); // whsec_…

// Throws when the signature is wrong or the message is too old.
const { type, data } = webhook.verify(body, request.headers);`,
    'Python': `# pip install standardwebhooks
import os

from standardwebhooks.webhooks import Webhook

webhook = Webhook(os.environ["WEBHOOK_SECRET"])  # whsec_…

# Raises when the signature is wrong or the message is too old.
event = webhook.verify(body, request.headers)`,
    '.NET': `// dotnet add package StandardWebhooks.StandardWebhooks
using StandardWebhooks;

var webhook = new Webhook(Environment.GetEnvironmentVariable("WEBHOOK_SECRET")!); // whsec_…

// Throws when the signature is wrong or the message is too old.
var headers = new System.Net.WebHeaderCollection
{
    { "webhook-id", request.Headers["webhook-id"] },
    { "webhook-timestamp", request.Headers["webhook-timestamp"] },
    { "webhook-signature", request.Headers["webhook-signature"] },
};
webhook.Verify(body, headers);`,
    'Java': `// Maven: com.standardwebhooks:standardwebhooks
import com.standardwebhooks.Webhook;

var webhook = new Webhook(System.getenv("WEBHOOK_SECRET")); // whsec_…

// Throws when the signature is wrong or the message is too old.
// headers is a java.net.http.HttpHeaders with the three webhook- headers.
webhook.verify(body, headers);`,
    'Go': `// go get github.com/standard-webhooks/standard-webhooks/libraries/go
import standardwebhooks "github.com/standard-webhooks/standard-webhooks/libraries/go"

webhook, err := standardwebhooks.NewWebhook(os.Getenv("WEBHOOK_SECRET")) // whsec_…
if err != nil {
	return err
}

// Fails when the signature is wrong or the message is too old.
err = webhook.Verify(body, request.Header)`,
    'Rust': `// cargo add standardwebhooks
use standardwebhooks::Webhook;

let webhook = Webhook::new(&std::env::var("WEBHOOK_SECRET")?)?; // whsec_…

// Fails when the signature is wrong or the message is too old.
// headers is the http::HeaderMap of the request.
webhook.verify(body, &headers)?;`,
  },
};
