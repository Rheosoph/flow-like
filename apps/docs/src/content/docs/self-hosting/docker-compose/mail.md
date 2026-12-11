---
title: Email delivery and events
description: Configure SMTP notifications and receive email events through the mail ingress gateway
sidebar:
  order: 24.5
---

Platform notifications need an outbound mail provider. Inbound email events and
bot addresses also need a receiving domain and an ingress service. Configure
these independently; an SMTP password alone does not enable incoming mail.

## SMTP notifications

Obtain the relay hostname, port, TLS mode, username and password from your mail
provider. Choose a verified sender address and display name. The API supports
password-based SMTP authentication with required TLS; it does not use a
Microsoft sign-in token as an SMTP password.

For a new deployment, use an existing company relay or a managed SMTP provider
that supports your sender domain and delivery volume. Azure Communication
Services Email, including SMTP, retires on September 30, 2028; Microsoft
recommends migrating existing workloads instead of onboarding new solutions.
See the [ACS retirement guide](https://learn.microsoft.com/en-us/azure/communication-services/acs-retirement-and-breaking-changes-guide).

Merge this fragment into the API's complete runtime hub configuration, replacing
the example sender with an address approved by your provider:

```json
{
  "mail": {
    "provider": "smtp",
    "from_email": "notifications@example.com",
    "from_name": "Flow-Like",
    "smtp": {
      "host_env": "FLOW_LIKE_MAIL_HOST",
      "port_env": "FLOW_LIKE_MAIL_PORT",
      "username_env": "FLOW_LIKE_MAIL_USERNAME",
      "password_env": "FLOW_LIKE_MAIL_PASSWORD",
      "tls": "starttls"
    }
  }
}
```

`starttls` requires a successful TLS upgrade before authentication, commonly on
port 587. `tls` opens TLS immediately, commonly on port 465. Use the mode and
port specified by the provider. Omitting `tls` preserves the older implicit TLS
behavior. STARTTLS for platform mail requires an API image containing the
`SmtpSettings.tls` support; older images always use implicit TLS.

Supply the four named environment variables to the **API container**, keeping
the password in the deployment's secret store. The JSON contains variable
names, not their values. If `MAIL_PROVIDER` is set, it overrides the JSON's
provider; set it to `smtp` or remove the override. Keep the existing OIDC,
database and storage settings when updating the runtime configuration.

For Kubernetes, create a private environment file locally with the four values,
restrict it to the operator, and create the Secret from that file:

```sh
chmod 600 /private/path/flow-like-smtp.env
kubectl -n flow-like create secret generic flow-like-smtp \
  --from-env-file=/private/path/flow-like-smtp.env
```

Add this reference to the existing Helm values, preserving other `api.envFrom`
entries, then apply the reviewed release:

```yaml
api:
  envFrom:
    - secretRef:
        name: flow-like-smtp
```

For Compose, pass the same variables through the API service's private
environment file. Restart the API after changing the configuration or Secret.
Check for `Failed to initialize mail client` in its logs. A healthy API does not
prove SMTP delivery: the client connects only when sending. Once an operator
approves a test recipient, trigger one notification and verify receipt and the
provider's delivery record. Do not send customer mail as a readiness probe.

## Inbound email

The optional `docker-compose.mail.yml` overlay adds two services. `mail-postfix`
is the public MX for one receiving domain. It checks each recipient with the
`mail-ingress` gateway and hands accepted messages to it over LMTP. The gateway
stores every message through the API, which runs the matching inbound email
event on the server.

## Prepare

- Choose a dedicated receiving domain, such as `events.example.com`. Publish
  an MX record for it that points to the public MX hostname, and allow inbound
  TCP port 25 to the host.
- Obtain a TLS certificate chain and key that cover the MX hostname. Postfix
  offers STARTTLS with them.
- As a platform administrator, register a service token with
  `POST /api/v1/admin/sinks` and the body below, then save the returned token
  to a file readable only by the deployment user. Revoking the registration
  stops ingestion immediately.

  ```json
  { "sink_type": "inbound_email", "name": "Postfix mail ingress" }
  ```

## Configure

Add the overlay to `COMPOSE_FILE` and set its variables in `.env`:

```dotenv
COMPOSE_FILE=docker-compose.yml:docker-compose.mail.yml
INBOUND_MAIL_DOMAIN=events.example.com
MAIL_POSTFIX_HOSTNAME=mx.example.com
MAIL_SINK_JWT_FILE=/etc/flow-like/mail-sink.jwt
MAIL_TLS_CERTIFICATE_FILE=/etc/flow-like/mx-fullchain.pem
MAIL_TLS_KEY_FILE=/etc/flow-like/mx-key.pem
```

| Variable | Default | Meaning |
| --- | --- | --- |
| `INBOUND_MAIL_DOMAIN` | required | Receiving domain. Also enables inbound email on the API |
| `MAIL_POSTFIX_HOSTNAME` | required | Public MX hostname, covered by the certificate |
| `MAIL_SINK_JWT_FILE` | required | File containing the registered `inbound_email` token |
| `MAIL_TLS_CERTIFICATE_FILE`, `MAIL_TLS_KEY_FILE` | required | SMTP certificate chain and private key |
| `MAIL_BIND_ADDRESS` | `0.0.0.0` | Address on which port 25 is published |
| `MAIL_MAX_MESSAGE_BYTES` | `10485760` | Largest accepted message, at most 40 MiB |
| `MAIL_OPERATOR_ADDRESS` | empty | Mailbox that receives `postmaster@` and `abuse@` mail |
| `MAIL_AUTOMATION_ENABLED` | `false` | The API's `sending_enabled` setting |

The overlay builds its images locally. Build them, then start as usual:

```bash
docker compose build mail-ingress mail-postfix
python3 scripts/up.py
```

Create an active inbound email event with server execution, send a test
message to its address and check `docker compose logs mail-postfix mail-ingress`.

## Sending

The overlay starts the API receive-only. `MAIL_AUTOMATION_ENABLED` decides
`sending_enabled` and overrides the value in the runtime configuration.
Before setting it to `true`, configure an outbound provider: the transactional
`mail` section of the hub configuration with SMTP, SendGrid or SES, or an SMTP
`outbound` block in the private `mail_automation` section of the runtime
configuration. Azure Communication Services cannot send from event
addresses. Without a provider the API logs the problem and keeps sending
disabled.

## Network boundary

Postfix relays mail only to the receiving domain; it is not an open relay.
The gateway's LMTP and recipient lookup listeners are on two internal
networks: `mail`, shared with Postfix, and `mail-api`, shared with the API
gateway it calls. Runtimes and other services cannot reach them, and the
gateway has no internet access.

The gateway caches recipient lookups for 30 seconds when an address exists
and for 10 seconds when it does not. A message sent to a new address within
10 seconds of a rejected attempt is rejected as well. Every stored message is
checked against the API again.

## A public mail edge with KumoMTA

KumoMTA can provide an SMTP relay in front of this deployment. It operates a
delivery queue and can accept inbound mail for explicitly configured domains;
it does not provide POP3 or IMAP mailboxes. Flow-Like still needs its ingress
adapter to turn a received message into an email event. There is no packaged
KumoMTA-to-Flow-Like adapter in this repository. A possible deployment routes
the receiving domain over a private connection to Postfix and the existing
gateway, with recipient validation and queue retry behavior tested before
publishing MX records. See KumoMTA's [inbound routing](https://docs.kumomta.com/faq/receiving_inbound_mail/)
and [mailbox scope](https://docs.kumomta.com/faq/pop3_imap/).

For outbound submission, keep the listener private or require authenticated
STARTTLS and restrict the allowed sender domains. KumoMTA's
[SMTP authentication](https://docs.kumomta.com/userguide/policy/inbound_auth/)
requires a TLS-protected connection. Keep its administration listener off the
public network. Operating the relay also means maintaining its queue disk,
DKIM keys, bounce processing, delivery logs and sending reputation.

Before choosing an Azure VM for direct delivery, check the subscription type.
Microsoft permits outbound TCP 25 for standard Enterprise Agreement and MCA-E
subscriptions; Enterprise Dev/Test needs an exemption, and other subscription
types are blocked. Authenticated upstream SMTP on port 587 is available across
subscription types. A KumoMTA relay that uses such an upstream still depends on
that delivery service. See [Azure SMTP restrictions](https://learn.microsoft.com/en-us/troubleshoot/azure/virtual-network/troubleshoot-outbound-smtp-connectivity)
and [KumoMTA smarthost routing](https://docs.kumomta.com/faq/relay_to_smarthost/).

Direct delivery needs a stable public IP, matching forward and reverse DNS,
SPF, DKIM and DMARC, plus working port-25 egress. Azure validates a public IP's
PTR target against its forward DNS; see [Azure reverse DNS](https://learn.microsoft.com/en-us/azure/dns/dns-reverse-dns-for-azure-services).
Decide the sending and receiving domains, DNS ownership, Azure subscription,
private route to the cluster and bounce mailbox before provisioning the edge.

## Limits

Postfix accepts at most 100 recipients per message and 20 concurrent
connections per client. Within each minute, one client may open 60
connections, send 60 messages and name 200 recipients. Clients over a limit
receive a temporary failure and retry later. Limits apply per client address
as Postfix sees it: when a proxy forwards the connections, its clients share
one budget. To change them, edit
`apps/backend/mail-ingress/postfix/main.cf` and rebuild the image.

## Role mailboxes

Mail servers are expected to accept `postmaster@` their domain. Set
`MAIL_OPERATOR_ADDRESS` to a mailbox on another domain to forward
`postmaster@` and `abuse@` of the receiving domain to it. Postfix sends these
over outbound SMTP, so the host needs outbound TCP port 25, which many cloud
providers block by default. Forwarded mail can fail the operator provider's
SPF checks. Without the variable, Postfix rejects both addresses with
`550 5.1.1`.

## Sender authentication and filtering

This path forwards no SPF, DKIM, DMARC, spam or virus verdicts. The event's
authentication metadata stays empty, so checks based on those verdicts do not
apply: a reply is not refused because the original message failed DMARC or a
spam or virus scan. Treat the sender and content as unverified in flows that
act on them.

To filter mail before it reaches Flow-Like, add a milter such as
[rspamd](https://rspamd.com/doc/integration.html) in a derived Postfix image:
set `smtpd_milters = inet:rspamd:11332` and `milter_default_action = tempfail`,
and let rspamd reject spam and, with ClamAV, viruses instead of only adding
headers. Its container needs to share a network with Postfix and needs
internet DNS for SPF, DKIM and DMARC lookups. The gateway passes no rspamd
result to the flow. It also requires the Postfix `Received` header to remain
the first header, so the milter must not insert headers above it.
