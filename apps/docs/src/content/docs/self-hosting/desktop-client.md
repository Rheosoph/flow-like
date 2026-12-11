---
title: Desktop Client Configuration
description: Connect a desktop profile to your self-hosted backend while keeping other profiles.
sidebar:
  order: 56
---

Each desktop Profile has a hub address and a separate sign-in session. Create a
second Profile for a company or lab hub to keep the existing hosted Profile
available. Switching Profiles selects that hub's account and models; it does
not move projects between hubs.

## Before connecting

The desktop machine must resolve and reach the API and browser hostnames. For
an internal hub, connect to the company network or VPN first. Install the
organization's certificate authority through its trusted distribution process.
Both native requests and the sign-in browser must trust the certificate.
HTTPS is required for native sign-in, except for loopback development endpoints.

Use the **API origin**, such as `https://api.example.com`, rather than the browser
application URL or a board link. The API's `/api/v1/auth/openid` response must
describe the intended identity provider. The identity provider must accept the
actual desktop client's redirect URI and public-client PKCE flow. A working
browser sign-in alone does not establish that the desktop callback works. The
[Entra ID guide](/self-hosting/entra-id/) describes the browser configuration.
For Entra desktop sign-in, register the installed client's exact callback on a
public-client platform, such as **Mobile and desktop applications**, using a
redirect URI that Entra supports for that platform. The native token exchange
does not send a browser `Origin` header, so an SPA redirect registration cannot
be assumed to work. Validate the installed client's callback and client ID
before distributing a client; do not copy browser registration settings
without checking them.

## Add another hub

In desktop builds with the **Hub API URL** field:

1. Open the Profile selector in the upper-left navigation and choose **Add profile**.
2. Give the Profile a distinct name, such as **Company lab**.
3. Set **Hub API URL** to the company's API origin. A bare hostname uses HTTPS.
4. Create the Profile and sign in when prompted. Check the hub shown beneath
   the active Profile name before opening online projects.
5. Use the same selector to return to the original Profile. Its hub and login
   remain separate.

If the hub field is disabled, that desktop build has a fixed API override.
Use a build without `NEXT_PUBLIC_API_URL` to select hubs per Profile. If the
field is absent, update to a desktop build containing this feature. The
`.flow` and `.flow-app` file import paths import workflows and applications;
they do not import a hub Profile. Do not overwrite global settings or saved
credentials to simulate a Profile import.

## Defaults and dedicated builds

`FLOW_LIKE_API_URL` supplies the native default hub when settings are first
created. Existing installations load their saved settings instead. Changing
this environment variable does not retarget existing Profiles or add a new
Profile, so it is not a switch for an already configured desktop.

| Setting | Scope |
| --- | --- |
| `FLOW_LIKE_API_URL` | Full native default API URL for initial settings creation |
| `FLOW_LIKE_CONFIG_DOMAIN` | Native build-time default domain, without a scheme |
| `FLOW_LIKE_CONFIG_SECURE` | Native build-time default scheme; `true` selects HTTPS |
| `NEXT_PUBLIC_API_URL` | Frontend build-time override that takes precedence over Profile hubs |
| `NEXT_PUBLIC_REDIRECT_URL` | Build-time sign-in redirect override; must match the identity-provider registration |

For a client intended to switch between hubs, omit the frontend API override.
For a dedicated company build, align its API override, native default hub,
identity-provider configuration and redirect URI. Never ship a client secret
in a desktop build. Do not use an empty URL to disable a setting; remove the
override instead.

## Check the connection

After the Profile is configured, verify that the API is reachable with normal
certificate verification:

```sh
curl --fail https://api.example.com/health/live
curl --fail https://api.example.com/api/v1/auth/openid
```

A successful health response verifies reachability, not account access. Sign in
to the new Profile, open one authorized online project and check its model
catalog. Then switch back and confirm that the original Profile still reaches
its original hub.

If native requests fail while the browser works, check certificate trust and
DNS in both contexts. A browser exception for an untrusted certificate does
not install trust for native clients. If sign-in returns to the wrong host,
compare the build's redirect override with the hub's OpenID response and the
identity-provider registration.

## Related

- [Profiles](/start/profiles/)
- [Docker Compose Deployment](/self-hosting/docker-compose/overview/)
- [Kubernetes Deployment](/self-hosting/kubernetes/overview/)
- [Execution Backends](/self-hosting/execution-backends/)
