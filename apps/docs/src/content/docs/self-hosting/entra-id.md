---
title: Microsoft Entra ID sign-in
description: Configure company browser sign-in with Microsoft Entra ID for any Flow-Like deployment.
sidebar:
  order: 5
---

Use your company's Microsoft Entra ID workforce tenant to sign in to Flow-Like
in a browser. The same registrations and identity configuration apply whether
the backend runs on Kubernetes, Docker Compose, Azure, AWS or GCP. Each hosting
platform supplies the same identity settings through its own runtime
configuration.

This procedure uses two app registrations: **Flow-Like API** defines the resource
users can access, and **Flow-Like Web** requests access on their behalf. Entra
authenticates the user; Flow-Like stores its own application permissions.

This guide covers a single workforce tenant and the browser client. Entra
External ID customer tenants and native desktop callbacks need their own
configuration. Azure managed identities for databases and storage are also
separate from employee sign-in.

## Before you start

Choose the browser and API HTTPS origins, for example `https://app.example.com`
and `https://api.example.com`. The browser must reach both and Microsoft's
sign-in endpoints. The API must reach the tenant's signing-key endpoint.
Internal DNS names can remain private: the authorization flow redirects the
user's browser back to the application. Clients must trust the HTTPS
certificates, including an internal certificate authority when one is used.

Have a tenant administrator available to register applications and grant the
required consent. Keep production and lab registrations separate. Record these
public values as you work:

| Value | Where it comes from | Used for |
| --- | --- | --- |
| `TENANT_ID` | Directory (tenant) ID on either registration's Overview | Tenant-specific issuer and signing keys |
| `API_APPLICATION_ID` | Application (client) ID of Flow-Like API | API audience and scope prefix |
| `SPA_APPLICATION_ID` | Application (client) ID of Flow-Like Web | Browser client identity |
| Browser origin | Your deployment's web URL | Callback and logout destinations |

Use API images that support `user_info_source: "access_token_claims"` and
`required_access_token_scopes`, and a browser image that uses the API account ID.
These are supported by the current repository source; select release images
containing that support. Adding the fields to an older deployment's JSON does
not upgrade its authentication implementation.

## 1. Register the API

In the [Microsoft Entra admin center](https://entra.microsoft.com/), select the
company directory, then open **Entra ID → App registrations → New registration**.
Name it **Flow-Like API**, select **Accounts in this organizational directory
only**, and register it without a redirect URI. Record its application and
tenant IDs, and assign an owner.

Open **Expose an API** and save `api://API_APPLICATION_ID` as the Application ID
URI. Add a scope with these values:

| Field | Value |
| --- | --- |
| Scope name | `access_as_user` |
| Who can consent | Admins only |
| Admin consent display name | Access Flow-Like as the signed-in user |
| Admin consent description | Allow the browser application to call Flow-Like with the signed-in user's permissions. |
| State | Enabled |

The saved scope should be `api://API_APPLICATION_ID/access_as_user`. This grants
delegated API access; it does not grant the Flow-Like administrator role.
See Microsoft's [API scope configuration](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-configure-app-expose-web-apis).

In **Manifest**, set the existing `api.requestedAccessTokenVersion` property to
`2` and save. The relevant fragment is:

```json
{
  "api": {
    "requestedAccessTokenVersion": 2
  }
}
```

Edit that property in the existing manifest, preserving its other settings.
The API registration controls the access-token format, independently of the
endpoint the browser uses. See [Microsoft's token-version property](https://learn.microsoft.com/en-us/graph/api/resources/apiapplication?view=graph-rest-1.0).

## 2. Register the browser client

Create another registration named **Flow-Like Web**, using the same single-tenant
account setting. Record its application ID as `SPA_APPLICATION_ID` and assign an
owner. Open **Authentication → Add a platform → Single-page application** and
register these exact URLs for the example deployment:

| URL | Purpose |
| --- | --- |
| `https://app.example.com/callback` | Sign-in callback |
| `https://app.example.com/` | Return destination after logout |

Use your actual browser origin, including the correct scheme, port and paths.
The logout destination must also match a registered redirect URI. It is not a
front-channel logout handler; leave that separate field unset for this setup.
See [SPA configuration](https://learn.microsoft.com/en-us/entra/identity-platform/scenario-spa-app-configuration)
and [sign-out redirects](https://learn.microsoft.com/en-us/entra/identity-platform/v2-protocols-oidc#send-a-sign-out-request).

Flow-Like uses authorization code flow with PKCE. Leave implicit access-token
and ID-token grants disabled, and create no client secret for this browser
registration. A browser cannot keep a client secret. See Microsoft's
[authorization code flow for SPAs](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow).

## 3. Grant the browser permission to use the API

On **Flow-Like Web**, open **API permissions → Add a permission → My APIs**.
Select **Flow-Like API → Delegated permissions → access_as_user**, then add the
permission. Have the authorized tenant administrator select **Grant admin consent
for your organization**. Verify that this permission shows **Granted**.

If the API is absent from **My APIs**, check the selected directory and ownership
of both registrations. These steps follow Microsoft's
[client-to-API permission procedure](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-configure-app-access-web-apis).

This sign-in path needs a token for the Flow-Like API. Microsoft Graph
`User.Read` is not a substitute for `access_as_user`, and is not required by
Flow-Like's access-token profile mode.

## 4. Choose who can sign in

For a restricted company rollout, open **Enterprise applications**, find the
service principals for Flow-Like Web and Flow-Like API by their application IDs,
and set **Properties → Assignment required? → Yes**. Assign the intended users
to each under **Users and groups**. Use group assignments if your tenant's
licensing permits them. Complete admin consent before testing.

Test with an assigned ordinary user and an unassigned ordinary user; a Global
Administrator is not a suitable negative test for assignment restrictions.
See Microsoft's [assignment controls](https://learn.microsoft.com/en-us/entra/identity-platform/howto-restrict-your-app-to-a-set-of-users)
and [user/group assignment requirements](https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/assign-user-or-group-access-portal).

Entra assignment controls sign-in eligibility. Entra groups, app roles and tenant
administrator status do not automatically become Flow-Like roles in this setup.
Manage Flow-Like permissions separately after the account's first login.

## 5. Configure the Flow-Like Hub

Merge this `authentication` section into your complete Hub configuration,
replacing every placeholder and the example browser origin:

```json
{
  "authentication": {
    "variant": "openid",
    "openid": {
      "authority": "https://login.microsoftonline.com/TENANT_ID/v2.0",
      "issuer": "https://login.microsoftonline.com/TENANT_ID/v2.0",
      "client_id": "SPA_APPLICATION_ID",
      "audience": "API_APPLICATION_ID",
      "redirect_uri": "https://app.example.com/callback",
      "post_logout_redirect_uri": "https://app.example.com/",
      "response_type": "code",
      "scope": "openid profile email offline_access api://API_APPLICATION_ID/access_as_user",
      "discovery_url": "https://login.microsoftonline.com/TENANT_ID/v2.0/.well-known/openid-configuration",
      "jwks_url": "https://login.microsoftonline.com/TENANT_ID/discovery/v2.0/keys",
      "user_info_url": null,
      "user_info_source": "access_token_claims",
      "required_access_token_scopes": ["access_as_user"]
    }
  }
}
```

`client_id` is the browser application's ID; `audience` is the API application's
GUID, without `api://`. The requested scope has the full API URI prefix, while
the required scope is its short name. Use the tenant-specific issuer shown here,
rather than `common` or `organizations`, for this single-tenant configuration.

The API verifies the token's signature, issuer, audience, tenant, authorized
client, expiry and delegated scope before reading profile claims. ID tokens and
application-only tokens cannot authenticate a user through this mode. The API
does not send its custom-audience token to Microsoft Graph UserInfo.

For optional display/contact fields, open the **API** registration's **Token
configuration → Add optional claim → Access** and select fields such as `email`,
`given_name` or `family_name`. Changing the Web registration's ID-token claims
does not change API access tokens. Missing email does not prevent this mode's
account bootstrap, and email is not an authorization identifier. See
[optional claims](https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims).

### Supply the configuration to your deployment

Keep the deployment's existing `provider`, storage, features and other Hub
settings. Choosing Entra does not change an AWS or GCP backend into an Azure
backend. Runtime API overrides replace the **whole document**, so the fragment
above is not a complete runtime configuration.

| Deployment | Configuration path |
| --- | --- |
| Docker Compose | Set `FLOW_LIKE_RUNTIME_CONFIG_FILE` to the complete host-side Hub JSON. Follow [Hub configuration and identity](/self-hosting/docker-compose/configuration/#hub-configuration-and-identity). Recreate the API and sink services after changes. |
| Kubernetes / Helm | Supply the complete Hub JSON through `FLOW_LIKE_CONFIG_FILE` to the setup helper, then deploy its generated Secret. For existing releases, update the selected Hub configuration Secret and roll the API. See [runtime API configuration](/self-hosting/kubernetes/configuration/#runtime-api-and-web-configuration). |
| NixOS Kubernetes helper | Fill `identity.example.json` with the public IDs and site origins, then run [prepare-application.py](/self-hosting/kubernetes/scripts/#prepare-applicationpy). NixOS does not register Entra applications. |
| Azure, AWS or GCP | Use one supported `FLOW_LIKE_CONFIG_*` runtime source and restart or deploy a new API revision. See [runtime API configuration](/self-hosting/containers/#runtime-api-configuration), [Azure](/self-hosting/azure/deployment/), [AWS](/self-hosting/aws/operations/) and [GCP](/self-hosting/gcp/deployment/). |

Configure the web container with the browser-reachable API URL and the same
callback/logout URLs as the registration. Compose uses its `NEXT_PUBLIC_*`
deployment settings; Helm uses `web.runtimeConfig`. See
[runtime web configuration](/self-hosting/containers/#runtime-web-configuration).
Allow the browser origin in the API's CORS settings, and restart or recreate
affected containers after configuration changes. No Entra client secret is
needed for this browser sign-in path.

## 6. Verify login and grant application administration

Open the browser URL, sign in with an assigned user, and complete the tenant's
authentication requirements. In the browser's Network panel, confirm that the
authenticated `GET /api/v1/user/info` request succeeds. Record only its returned `id`
when identifying the account for an administrator grant. The SPA ID-token
subject and email address are not substitutes for this API account ID.

For the managed PostgreSQL cluster created by the Kubernetes database helper,
use [bootstrap-admin.py](/self-hosting/kubernetes/scripts/#bootstrap-adminpy).
It prepares a reviewable account/database plan before granting the first
administrator role. That helper specifically requires Kubernetes and
CloudNativePG. Other deployment types need an operator-reviewed bootstrap in
their own database; this guide does not provide an automated first-admin command
for them. Once an administrator exists, use Flow-Like's administrator controls
for further grants. Entra consent alone never performs this step.

Refresh the granted user's session and verify access to `/admin`. Also test
logout, login as a second assigned user, object upload/download and a
representative workflow. Retain the public registration IDs and callback URLs
with the deployment configuration. Replacing registrations or changing tenant
requires an account-identity migration review, not just a hostname edit.

## Connect Outlook and other Microsoft nodes

Signing in to Flow-Like does not grant workflows access to Microsoft Graph.
Outlook, Teams, SharePoint and other Microsoft nodes use a separate delegated
connection under the Hub's `oauth_providers.microsoft` setting. An empty
`oauth_providers` object leaves these connections unavailable.

Use a browser image containing the deployment-origin OAuth callback support.
The web client and hosted interfaces return to `/thirdparty/callback` on the
origin where authorization began. Older images send this callback to
`https://flow-like.com/thirdparty/callback`; changing the Hub JSON does not
correct that browser behavior.

1. Create a separate single-tenant registration named **Flow-Like Microsoft
   Connector**. Keep the two application-login registrations above unchanged.
2. Under **Authentication**, add a **Web** platform with the exact callback
   `https://app.example.com/thirdparty/callback`. Register each browser origin
   that hosts a Flow-Like interface, including its port when applicable. This
   connection exchanges codes on the API server, so its platform is Web.
3. Open **API permissions → Add a permission → Microsoft Graph → Delegated
   permissions**. Search for `User.Read` and `offline_access`, then select the
   service permissions from the table below. `User.Read` may already be listed;
   `offline_access` appears under **OpenId permissions**. Select **Add
   permissions** to save. For tenant-wide consent, an authorized administrator
   selects **Grant admin consent for [organization]** on the permissions page
   and confirms. Verify the selected rows show **Delegated** and **Granted for
   [organization]**.
4. Create a client secret and supply its value only to the API's secret store,
   for example as `MICROSOFT_OAUTH_CLIENT_SECRET`. Record its expiry and arrange
   rotation. Keep the secret out of browser configuration and committed files.
5. Add this provider to the existing Hub runtime configuration, substitute
   the tenant and connector application IDs, and restart the API:

   ```json
   {
     "oauth_providers": {
       "microsoft": {
         "name": "Microsoft",
         "client_id": "CONNECTOR_APPLICATION_ID",
         "client_secret_env": "MICROSOFT_OAUTH_CLIENT_SECRET",
         "auth_url": "https://login.microsoftonline.com/TENANT_ID/oauth2/v2.0/authorize",
         "token_url": "https://login.microsoftonline.com/TENANT_ID/oauth2/v2.0/token",
         "userinfo_url": "https://graph.microsoft.com/v1.0/me",
         "scopes": ["User.Read", "offline_access"],
         "pkce_required": true,
         "requires_secret_proxy": true,
         "use_device_flow": false,
         "use_implicit_flow": false
       }
     }
   }
   ```

This is a fragment to merge into the Hub document. Preserve other providers.
On Kubernetes, `api.env` can map the named variable from a Secret key; the
runtime configuration contains only its reference. The API resolves it at
runtime and removes secret fields from the public Hub response.

For Kubernetes, the repository can prepare this merge offline. Start with the
current full Hub JSON and the release's effective Helm values in JSON, including
the complete `api.env` and `executionManager.allowedHttpsHosts` lists. Using only
a partial values fragment could replace entries supplied by another values file.
Keep these inputs private because existing deployment settings can contain
credentials.

```sh
umask 077
python3 apps/backend/kubernetes/scripts/configure-microsoft.py \
  --hub current-hub.json \
  --values current-values.json \
  --tenant-id TENANT_UUID \
  --client-id CONNECTOR_APPLICATION_UUID \
  --secret-name flow-like-microsoft-connector \
  --runtime-secret-name flow-like-hub-microsoft \
  --output-dir prepared-microsoft
```

The new directory contains `hub.json` and `values-site.json` with owner-only
permissions. The helper preserves image pins, other providers and existing API
environment entries, then adds the Microsoft provider, its API Secret reference
and `graph.microsoft.com` to the execution gateway's allowed hosts. It does not
read the connector secret, contact Entra or Kubernetes, grant consent, or deploy.
It refuses a conflicting Microsoft provider instead of replacing it.

Review both files. Create the connector Secret with the
`MICROSOFT_OAUTH_CLIENT_SECRET` key using your secret-management process, and
create the new Hub Secret from the merged `hub.json` under the runtime
configuration's existing key, normally `flow-like.config.json`. Keep the prior
Hub Secret for rollback. Deploy the reviewed values with your existing release
procedure, then verify the API and execution manager are ready before connecting
Microsoft in the browser. The connector secret must be referenced only by the
API. Record its expiry from **Certificates & secrets** for rotation; the secret
value and a local file's timestamps do not encode that expiry.

### Choose permissions for the workflows you use

`User.Read`, `offline_access`, `Mail.Read` and `Mail.Send` cover the connector's
basic sign-in and Outlook mail nodes. Other integrations need their own Graph
permissions. Add those permissions to the **Microsoft Connector** registration,
grant the consent required by your tenant, then reconnect Microsoft in
Flow-Like so the access token includes the newly requested scopes. Keep the
application-login registrations separate.

The table lists the scopes declared by the current built-in nodes. Select the
rows needed by your workflows; this is not a list to grant to every deployment.
Flow-Like checks the required scope names individually. When a workflow uses
both read and write nodes, pre-consent both sets of scopes. For example,
SharePoint read and edit nodes together request `Sites.Read.All` and
`Sites.ReadWrite.All`. The connection check does not treat the write scope as a
replacement for the declared read scope.

| Workflow action | Delegated permissions declared by the nodes |
| --- | --- |
| Read Outlook mail or attachments | `Mail.Read` |
| Send Outlook mail | `Mail.Send` |
| Calendar read and edit nodes | Read: `Calendars.Read`; edit: `Calendars.ReadWrite` |
| Read contacts | `Contacts.Read` |
| OneDrive read and edit nodes | Read: `Files.Read.All`; edit: `Files.ReadWrite.All` |
| SharePoint read and edit nodes | Read: `Sites.Read.All`; edit: `Sites.ReadWrite.All` |
| Read Excel worksheets, ranges or tables; write ranges or add rows | `Files.ReadWrite` |
| Find Meeting Times | `Calendars.Read.Shared` |
| Read shared-mailbox folders, messages or attachments | `Mail.Read.Shared` |
| Send from a shared mailbox | `Mail.Send.Shared` |
| To Do list and task nodes | Read: `Tasks.Read`; edit: `Tasks.ReadWrite` |
| Planner task and bucket nodes | Read: `Tasks.Read`; edit: `Tasks.ReadWrite`; **List My Plans** also requests `Group.Read.All` |
| Teams discovery nodes | List joined teams: `Team.ReadBasic.All`; list channels: `Channel.ReadBasic.All`; both actions need both scopes |
| Teams channel message nodes | Read: `ChannelMessage.Read.All`; send: `ChannelMessage.Send` |
| Team and channel creation nodes | Create team: `Team.Create`; create channel: `Channel.Create` |
| OneNote notebook, section and page nodes | Read: `Notes.Read`; edit: `Notes.ReadWrite` |

Nodes add their required scopes to the authorization request. Grant only the
services the workflows need; the signed-in user also needs access to those
services, such as an Exchange Online mailbox for Outlook. See Microsoft's
[delegated permission reference](https://learn.microsoft.com/en-us/graph/permissions-reference)
and [confidential Web authorization-code flow](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow).

Some nodes need a separate permission review:

- **Excel:** Microsoft requires delegated `Files.ReadWrite` even for
  [reading a workbook range](https://learn.microsoft.com/en-us/graph/api/range-get?view=graph-rest-1.0).
  The Excel nodes request that scope. Granting only `Files.Read.All` does not
  satisfy their workbook API contract.
- **Meeting suggestions:** **Find Meeting Times** requests `Calendars.Read.Shared`,
  as required by Microsoft's [findMeetingTimes API](https://learn.microsoft.com/en-us/graph/api/user-findmeetingtimes?view=graph-rest-1.0).
  It requires a work or school account.
- **Shared mailboxes:** use **List Shared Mail Folders**, **List Shared Messages**,
  **Get Shared Message**, **Get Shared Message Attachments**, or **Send Shared
  Message** with a Microsoft Graph provider and the mailbox's user principal
  name (UPN). **Send Shared Message** also takes the mailbox's primary SMTP
  address as **From Address**; that address can differ from its UPN.
  Read nodes request `Mail.Read.Shared`; the send node requests `Mail.Send.Shared`.
  Personal-mail nodes keep their existing scopes and address `/me`. Shared nodes
  address `/users/{mailbox}`. The signed-in user also needs Exchange mailbox
  access. **Send Shared Message** requires **Full Access** plus **Send As** or
  **Send on Behalf**, and uses the shared mailbox's Sent Items when saving is
  enabled. Exchange settings can override the save behavior. See Microsoft's
  [shared-folder access](https://learn.microsoft.com/en-us/graph/outlook-share-messages-folders)
  and [sending from another mailbox](https://learn.microsoft.com/en-us/graph/outlook-send-mail-from-other-user)
  guides. Flow-Like does not grant these Exchange rights.
- **Generic Graph requests:** the request node declares `User.Read`; an arbitrary
  Graph endpoint can need additional scopes. The node has no scope input, and
  the consent dialog displays the configured scopes rather than editing them.
  An operator can add the endpoint's required scopes to the Hub's
  `oauth_providers.microsoft.scopes` array, preserving existing entries. These
  become base scopes for every Microsoft connection on that Hub. Add and
  consent the same permissions on the Connector registration, reload the Hub
  configuration, and authorize again. For example, a custom `/me/contacts`
  request needs `Contacts.Read` in addition to the existing base scopes.
- **Graph Search:** the search node requests `Files.Read.All`, `Mail.Read`,
  `Calendars.Read`, `Sites.Read.All` and `Chat.Read` together.

### Copilot and separate Microsoft services

Copilot nodes have different access requirements. Add the delegated Graph
permissions for the operations you intend to use:

| Operation | Microsoft Graph delegated permissions |
| --- | --- |
| Copilot Chat | `Sites.Read.All`, `Mail.Read`, `People.Read.All`, `OnlineMeetingTranscript.Read.All`, `Chat.Read`, `ChannelMessage.Read.All`, `ExternalItem.Read.All` |
| Copilot semantic search | `Files.Read.All`, `Sites.Read.All` |
| List or get meeting insights | `OnlineMeetingAiInsight.Read.All`, `User.Read` |
| Subscribe to one user's Copilot interaction notifications | `AiEnterpriseInteraction.Read`, `User.Read` |

The [Chat API](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/api/ai-services/chat/overview)
is a preview API and requires a Microsoft 365 Copilot add-on license.
[Meeting insights](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/api/ai-services/meeting-insights/onlinemeeting-list-aiinsights)
also require a Copilot license. The insight and notification nodes can resolve
an empty **User ID** from the signed-in user, which requires `User.Read`.
Notifications need a Microsoft-reachable HTTPS receiver that implements Graph's
subscription validation; an internal-only lab hostname is insufficient. The
subscription node defaults to 60 minutes and requires **Lifecycle Notification
URL** for longer subscriptions. The receiver must handle lifecycle events and
arrange renewal. The target user also needs the Copilot Chat service plan listed
in Microsoft's [notification requirements](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/api/ai-services/change-notifications/aiinteraction-changenotifications).

**Get Copilot Interactions** exports interaction history through an
[application-only API](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/api/ai-services/interaction-export/aiinteractionhistory-getallenterpriseinteractions).
It requires the **Application** permission `AiEnterpriseInteraction.Read.All`
and a Microsoft Graph **Token** provider supplied by an operator's application
credential flow. The standard delegated Microsoft connection cannot acquire
that token. Review that application access separately before granting it.
The export API also requires Microsoft's Copilot license with Graph-grounded chat.
**Get User Copilot Settings** remains unverified: its `/me/settings/copilot`
endpoint has no established public API contract or supported scope in this
integration. Extra consent does not qualify that node.

Services with another token audience need a separate Hub provider connection.
Their scopes cannot be combined into a Graph access token:

| Service | Hub provider | Delegated API permission / requested scope |
| --- | --- | --- |
| Work IQ Graph tools | `microsoft_workiq` | `api://workiq.svc.cloud.microsoft/WorkIQAgent.Ask` and `offline_access` |
| Copilot Studio | `microsoft_power_platform` | `https://api.powerplatform.com/CopilotStudio.Copilots.Invoke` and `offline_access` |
| Power Platform environment discovery | `microsoft_power_platform` | `https://api.powerplatform.com/EnvironmentManagement.Environments.Read` |
| Dataverse agent discovery | `microsoft_dataverse` | Dynamics CRM delegated `user_impersonation`; the discovery connection requests `https://globaldisco.crm.dynamics.com/user_impersonation`, then acquires an environment-scoped token |

Work IQ also requires tenant enablement and the consent described in Microsoft's
[Work IQ permissions guide](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/work-iq/permissions).
Its API uses usage-based Copilot Credits independently of individual Copilot
licenses. New Work IQ SharePoint discovery/action tools use `WorkIQ.Read` or
`WorkIQ.Act`; the current Flow-Like Work IQ request node handles Graph paths and
does not implement those tools. See Microsoft's
[Work IQ overview](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/work-iq)
and [SharePoint tools](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/work-iq/sharepoint-iq).
Power Platform and Dataverse access also depends on the user's environment and
agent permissions. The [Power Platform permission reference](https://learn.microsoft.com/en-us/power-platform/admin/programmability-permission-reference)
and [Dataverse OAuth guide](https://learn.microsoft.com/en-us/power-apps/developer/data-platform/authenticate-oauth)
describe those service-specific registrations and resources.

Allow the browser and API to reach the tenant's Microsoft sign-in endpoints.
Workflow executors must reach `graph.microsoft.com`; Kubernetes installations
using the execution gateway must include it in
`executionManager.allowedHttpsHosts`. Approve any additional tenant storage
hosts needed by file-download redirects separately.

Reload the Hub, connect **Microsoft Graph (OAuth)**, and first test a read-only
node against the intended account. Verify that consent returns to your own
`/thirdparty/callback` and that the run completes. Test sending mail only with
an explicitly approved recipient.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| Redirect URI mismatch (`AADSTS50011`) | The callback must exactly match a URI on the Web registration's SPA platform. Check the browser runtime URL as well as the Hub JSON. |
| Consent required or permission not granted | The Web registration needs delegated `access_as_user` on Flow-Like API, with the tenant's required consent. Graph permissions do not replace it. |
| User is not assigned (`AADSTS50105`) | Check user/group assignment on both enterprise applications. Use a regular user when testing restrictions. |
| Browser login succeeds, API returns 401 | Inspect the token locally: `aud` must be the API GUID, `iss` the tenant's v2 issuer, `tid` the tenant ID, `azp` the Web application ID, and `scp` must include `access_as_user`. Confirm the API registration requests v2 tokens and deployed images support this configuration. |
| Graph UserInfo fails | Confirm `user_info_source` is `access_token_claims`, `user_info_url` is null, and the restarted API image contains this mode. |
| Login works, administration is denied | The account needs a Flow-Like administrator grant; being an Entra administrator does not grant it. |
| Logout returns to the wrong page | Match `post_logout_redirect_uri`, the web runtime logout URL and a registered redirect URI, including the trailing slash. |
| Browser cannot reach the callback or API | Check client DNS, VPN access, certificate trust and API CORS for the actual browser origin. |
| Login works, but Microsoft node sign-in is unavailable | Configure `oauth_providers.microsoft`, its connector client ID and the API-only secret reference. Application login uses a separate registration and permission. |
| Node consent returns to the public Flow-Like site | Deploy a browser image with the deployment-origin OAuth callback fix, then authorize again. |
| Microsoft connection succeeds, but a node gets a network denial | Check the execution gateway's approved HTTPS hosts and the node's required Graph permissions. |

Decode tokens only with a local tool or the browser's own diagnostics. Keep
tokens, authorization headers and client credentials out of support messages.
Microsoft's [access-token claim reference](https://learn.microsoft.com/en-us/entra/identity-platform/access-token-claims-reference)
explains the Entra fields.
