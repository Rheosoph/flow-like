---
title: Events
description: Configure events to trigger flows
sidebar:
  order: 40
---

Enable [Developer Mode](/start/developer-mode/) to see this workspace in the App navigation.

With **Events**, you can connect your **Flows** to App interfaces and external
systems. Create Pages in their owning Flow's **Explorer**, then use an Event to
expose each interface. See [Create Pages](/apps/pages/).

Creating a workflow-backed **Event** requires at least one existing **Flow** in
your app that includes an *event node*. You can create and manage them in your
app’s [**Flows** section](/apps/boards/).

Most workflow-backed Events target a specific *event node* within a particular
Flow. You can create multiple Events that reference the same event node and
differentiate them by their payloads and configurations. Page-target Events can
instead open a visual page directly.

![The Events workspace in Flow-Like Desktop, showing configured entry points and triggers](../../../assets/AppEvents.webp)

## Event Types

The list groups Events into **Entry points**, which people open as an App
interface, and **Triggers**, which receive requests, schedules, messages, or
other background input. UI-capable Events can have a route path.

Which Event types are available depends on the event node in the selected
Flow:

| Flow event node | Available Event types |
| --- | --- |
| **Chat Event** | Chat UI, Discord, Telegram, Teams Bot |
| **Inbound Email Event** | Inbound Email |
| **Mail Event** | Email |
| **Location Event** | Location Region |
| **Generic Event** | Generic Form, API, Deeplink |
| **Simple Event** | Quick Action, API, Cron, Daemon, Deeplink, REST, MCP |

The built-in UI types are **Chat UI**, **Generic Form**, and **Quick Action**.
A Page-target Event is also listed under Entry points because it opens a visual
page directly.

### Quick Action

A **Quick Action** adds a manually invoked action to the App. Its form can
collect exposed Flow variables before triggering the selected event node.

![The configuration screen for a Quick Action event in Flow-Like Desktop](../../../assets/QuickActionEvent.webp)

### Chat UI

A **Chat UI** Event invokes a Flow through the built-in
[chat interface](/apps/chat-ui/). It passes the chat context, such as message
history, to the event node and can also accept file attachments, tools, and
default prompts.

### Generic Form

A **Generic Form** creates a route-backed form from the Flow's exposed
variables. Submitting the form invokes the selected Generic Event node.

### External and background Events

- **API** exposes one configured HTTP endpoint.
- **REST** exposes a multi-endpoint REST surface with authentication.
- **MCP** exposes a Model Context Protocol server.
- **Cron** invokes a Flow on a schedule.
- **Daemon** supervises a long-running local Flow and can restart it after a
  failure.
- **Location Region** invokes a Flow when this device enters or leaves a
  configured circular region.
- **Deeplink** invokes a Flow through a Desktop deep link.
- **Discord**, **Telegram**, and **Email** connect their respective services to
  the compatible event node. Email here reads a mailbox through IMAP.
- **Teams Bot** connects a Chat Event to [Microsoft Teams](/topics/api-integrations/teams/).
- **Inbound Email** receives messages at a generated server address. Use an
  Inbound Email Event node and a server with [mail ingress configured](/self-hosting/docker-compose/mail/).

### Route incoming mail by plus tag

When your ERP needs a document for project `ERP-A7b`, ask the supplier to send
it to `orders+ERP-A7b@flow-like.me`. It reaches the Event that owns
`orders@flow-like.me`. Tags work on both the generated address and its active
alias. Only the base name can be claimed.

Connect **Addresses** on the Inbound Email Event node to **Break Struct**.
The `recipient` field includes the full delivery address even for Bcc mail.
The `recipient_tag` field gives you `ERP-A7b` with its original capitalization,
or `null` for untagged mail.

For a temporary request, look up the tag in your ERP and check that the
request is still open and the sender is allowed to supply the document.
Anyone can choose a tag. Tags don't expire on their own.

If one message reaches the same Event through several tags, the Event runs
once and uses the first matching recipient.

## Local and Remote availability

Event types are constrained by where their sink can run:

| Event type | Availability |
| --- | --- |
| API, Cron | Local or Remote |
| Daemon, Deeplink, Discord, Telegram, Email | Local |
| REST, MCP, Teams Bot, Inbound Email | Remote |
| Location Region | iOS or macOS sensor; Local or Remote workflow |
| Quick Action, Chat UI, Generic Form, Page target | App interface; Remote for hosted frontends |

Choose **Local** or **Remote** in the Event editor where both are supported.
REST and MCP Events can additionally be **Public** or **Internal**. An
Internal endpoint is callable by connected Apps through the App-connection
proxy and does not expose a public endpoint.

A run that a person triggers acts as that person: their role in the App, their
profile and their private models. That covers chats, forms, quick actions and
pages in the App, API and MCP calls with their login, hosted pages they open
while signed in, calls another App passes them through, and location crossings
on their device. Their own OAuth sign-ins are used when they provide them;
otherwise the Event's saved sign-ins are used, as long as the run-as person may
still run the Event. If they may not, the Event pauses for runs nobody triggers
and the person's run continues with only the sign-ins they provided.

A run that nobody triggers, such as a schedule, a webhook, a bot message, an
inbound email, an anonymous visit to a hosted page or a public API call, runs
as the Event's run-as person, with that person's role in the App, and needs no
personal access token. Whoever saves, restores, edits or switches the Event on
or off becomes its run-as person. Editing the Flow an Event runs at its latest
version, or publishing the exact version an Event is pinned to, does the same,
also while the Event is switched off. If the new run-as person cannot be
recorded, the edit is not saved and asks you to try again. When the person
changes, the Event's OAuth sign-ins and saved profile are cleared, so the new
person grants their own. Only someone whose role may
trigger Events can switch an Event on, or save or restore it while it is on.

Such runs use the current settings of the profile that the run-as person used
when saving the Event, or, once that profile is gone, their profile for this App
or else their first profile. Runs reach private models through the hub, which
never hands their keys to a run. Subscription models such as Claude Code, Codex,
GitHub Copilot and Microsoft 365 Copilot run only on their owner's desktop, so a
Remote Event cannot use them. An older Event saved before it had a person to
run as keeps the profile saved with it, without private models.

When the run-as person leaves the App, loses the right to trigger Events or no
longer has an active account, or when the personal access token of an older
Event stops working, the Event pauses for the runs that nobody triggers and the
App's owners and admins are notified. It shows **Paused: the person it ran as
can no longer run it**; switching it on again makes you its run-as person. Runs
that a person triggers keep working. Switching an Event off stops every run.
Events of an App that is not active do not fire, and fire again once the App is
active.

A Local Event of an online App runs on this computer and signs in to the hub
with a personal access token of the account signed in to the desktop app. The
first time this computer runs an Event, the desktop app asks you to allow it
and to choose a token; a token of another account is refused. An Event saved
before tokens were checked shows **Needs a token** and does not fire until you
choose one with **Add token** in its settings. A Local Event fires only while
the saved Profile is signed in as the account its token belongs to, on the same
hub. Opening another Profile does not change the trigger's account. Signing out
of the saved Profile, changing its account, or pointing it at another hub stops
the trigger from firing. Its token is never sent to another hub. A token needs
**Read & Write** access. Events of offline Apps need no token, but still retain
the Profile under which they were enabled.

Older device registrations without a saved Profile binding must be enabled
again. Desktop asks for consent and binds them to the selected Profile instead
of assigning them to whichever Profile happens to be open later.

### Publish a hosted chat, form or page

An App's chats, forms and pages can open from one link in the existing Flow-Like
web application, including its static export: `/a/<app-id>/<route>`. The route
selects the interface, the same way it does inside the App, so `/a/<app-id>/`
opens the App's default route and `/a/<app-id>/orders` opens the Event whose
route is `/orders`. Workflow execution runs on the Flow-Like server.

Each route is published separately. Hosting starts disabled, and turning it on
requires visitors to sign in by default.

1. Give the Event a **Route Path** under **Identity**. Chat UI, Generic Form,
   Quick Action and Page-target Events have one; the App's default Event
   answers `/`.
2. Select **Hosting** and turn on **Enable static hosting**.
3. To accept anonymous visitors, separately turn on **Allow anonymous access**
   and confirm the warning: anyone with the link can execute workflows, and the
   App owner pays for their usage. Leave this off to require sign-in.
4. Set execution to **Remote**, exposure to **Public**, and activate the Event.
   The Hosting section lists each requirement that is still missing, with a
   button to fix it. If the Flow fixes the execution location, change it in the
   Flow first.
5. Save the Event, then copy **Link to this route**.

The editor includes the API host in the link. With separate API and web hosts,
the API serves a link preview and opens the same path on the existing web application.
With a shared host, the path opens directly in the web application.

Shared links show the App's name, description and thumbnail, falling back to its
icon when no thumbnail is set. This branding is visible before sign-in for
every published hosted route. Page content and workflow execution still follow
the route's access settings.

Navigation between pages keeps visitors on the same App link and changes only
the route. A navigation target works when its Event is published too and uses
the same sign-in setting as the current page; otherwise visitors see that the
page has not been published on this link.

When sign-in is required, a visitor follows the installation's Flow-Like login
flow and returns to the same frontend. The workflow receives the authenticated
user's identity. **Public** exposure allows the hosted route to exist;
**Allow anonymous access** separately controls anonymous use.
Disabling hosting, removing the route, deactivating the Event or changing it to
Local or Internal removes hosted access for that route. Disabling hosting also clears the anonymous choice in
the editor, so enabling it again starts with sign-in required. Save the Event
to apply these changes.

A signed-in visitor's run acts as the visitor: their own role in the App, their
profile and their private models. A member keeps their role (never Owner or
Admin rights); a visitor who is not a member gets only what triggering Events
allows: the App cache, notifications to the App's members and connected Apps.
When the flow needs OAuth sign-ins, the page asks the visitor to connect their
own accounts; a visitor who skips uses the Event's saved sign-ins. Calls the run
makes to connected Apps pass the visitor through as themselves. An action a
page loaded for an earlier draft of the Flow stops working once the Flow
changes; reloading the page picks up the new draft.

An anonymous visitor's run uses the Event's run-as person instead: their profile
and models, and never more access than that person, limited to what triggering
Events allows. Before each anonymous visit, Flow-Like checks that the run-as
person can still run the Event; if not, the visitor sees an error, no run starts
and the Event pauses for runs nobody triggers. When a saved sign-in has
expired, an anonymous visitor learns only that the Event's owner must reconnect
it, not which service it is. A connected App treats an anonymous visitor's run
as anonymous: it records no user for it, loads no profile and keeps each run's
files apart.

Flow-Like checks these rights on every request a run makes, so a change also
applies to runs in progress. A hosted run can notify only members of the App.

Self-hosted installations use their existing web deployment and login callback.
See [Host chat, form and page frontends](/self-hosting/containers/#host-chat-form-and-page-frontends)
for static route and link-preview configuration.

### Quick actions and forms on a device

A Quick Action or Generic Form Event without a default Page can be deployed to a
device as part of a service. People start it there from **Devices** with
**Run now…**; nothing on the device runs it by itself. Deploying it moves
nothing away from the App: the App, the desktop app and every device it is
deployed to can offer it at the same time, and **Whole app** in the deploy
wizard includes it. An Event with a default Page is deployed as that Page.

- **Who may run it.** Everyone who may start the service may run its quick
  actions and forms, with inputs of their choice. App roles are not checked on
  the device. For an online App the run acts as the person who approved the
  service's cloud access, not as the person who pressed **Run**; for an offline
  App, as the device's local user.
- **The form comes from the device.** Its fields are the outputs of the Event's
  node in the Flow version the service runs, so a service that is not running
  shows no form. After the service is updated, an open form must be reloaded
  before it can run. File fields cannot be filled from **Devices**.
- **Limits.** The inputs of one run are at most 64 fields and 12 KiB. A service
  runs four of these runs at once and keeps eight more waiting; beyond that it
  answers that it is busy. A run that no instance of the service picks up
  within 30 seconds does not start. A run is stopped at the service's request
  time limit, or after one hour when the service has no web endpoint.
  **Stop this run** cancels it.
- **The result.** The device returns the Flow's result only to the person who
  started the run, shortened beyond 8 KiB, and keeps it for at most 24 hours and
  only until the device agent restarts. A failed run reports a fixed reason; the
  service's log has the details. A Flow that asks a question is stopped, because
  nobody can answer it on a device.
- **What is recorded.** The device's operation journal records who ran which
  Event and when, never the inputs or the result. The run itself records its
  input in the service's run history on the device, as every run does,
  including fields marked sensitive.
- **Spending.** Hosted models a run uses count against the service's spending
  limit.

A service that holds only quick actions and forms has no web endpoint and runs
one instance.

When the service also serves a Page, a chat or an Endpoint, its quick actions
and forms are on the service's page as well, where file fields can be filled.
That page runs them with `POST /run/{event id}` on the service's address, so
everyone who holds the service's access token can run them. These runs are not
in the operation journal; they count in the service's runs and its usage like
every other request.

### Location Regions

Add a **Location Event** node to a Flow, then create a **Location Region** Event
from it. Choose a Geometry Point center in longitude-latitude order, a radius
in meters, and entering, leaving, or both transitions. Save and activate the
Event to register the region on this device.

A Remote Event is watched on this device too. Each crossing goes to the hub,
which runs the server workflow as the account signed in on this device, with
its role, profile and private models, and passes it the configured center,
radius and transition. The device's OAuth sign-ins for the Event are used when
it has them; otherwise the Event's saved sign-ins are used. This device signs
in with a personal access token of that account; the token needs
**Read & Write**, and the account must be allowed to trigger Events. A
crossing sent again, for example after a lost answer, gets the run of its first
delivery instead of starting another one; this device retries a crossing for at
most 14 minutes, within the hub's 15-minute window. While the App is not
active, or while one of the Event's saved sign-ins needs to be reconnected, the
hub asks the device to retry and the region stays registered. When
the Event is paused or switched off, or the hub refuses a crossing for another
reason, this device stops watching the region. When the hub no longer accepts
the token, the Event shows **Needs a token**.

**While the app is open** stops monitoring when Flow-Like leaves the
foreground. **Also in the background** opts into native region monitoring.
Use the explicit permission buttons in the Event editor to grant location
access. Reading the permission status, editing a region, or activating an
Event never opens a permission prompt. iOS background monitoring requires
Always authorization; the operating system may ask for this in stages.

The editor shows authorization, monitoring errors, and the device's region
count. Up to **20 regions** can be monitored at once. On macOS, Flow-Like must
stay running and the computer must be awake. On iOS, the system schedules
crossing delivery, so callbacks can be delayed or unavailable after
force-quitting the app. Region monitoring does not record a continuous path.

The node's **Region center** Geometry output is the monitored center. It is not a
measurement of the device's position. Use **Get Current Location** separately
while the app is open when the workflow needs a fresh fix and its accuracy.

Pending crossings use an at-least-once queue, capped at 128 transitions and
one hour. A retry can deliver the same crossing again. Use **Transition ID**
to deduplicate workflow side effects. Disabling the Event or changing account
invalidates its pending crossings.

## Select the Flow implementation

An Event targets an event node in a Flow and can use:

- **Latest**, which follows the editable Flow draft; or
- a numbered, immutable Flow version.

Pin externally consumed or production-facing Events when draft changes should
not alter live behavior. See [Versioning](/studio/versioning/) and
[Release and roll back an Event](/apps/event-releases/) for Quality, Canary,
and Event History.

## Configure and test

1. Create the compatible event node in Studio.
2. In **Events**, create an Event and select the Flow, Flow version, and node.
3. Choose an Event type and execution location supported by that node.
4. Configure its route, schedule, service credentials, or interface options.
5. Activate the Event and test the complete invocation path.

For online and server-side behavior, see
[Offline vs. Online](/apps/offline-online/).

## Siri, Shortcuts, and native widgets

Use [Siri, Shortcuts, and Handoff](/apps/native-integrations/) to launch an
Event, return its result to another Shortcut action, or open a chosen App path.
Use [Native widgets](/apps/native-widgets/) for system launchers, charts, and
cached App Pages on iOS and macOS.
