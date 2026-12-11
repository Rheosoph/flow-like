---
title: Manage starter Profiles
description: Curate the Profile templates offered to new users
---

## Starter profiles

Administrators can curate the profiles offered to new users at `/admin/profiles` in the web and desktop apps. The old `/admin/user` and `/admin/user/edit` routes open the same manager.

The manager supports searching, sorting, creating, editing, duplicating, and deleting templates. The editor has a live profile preview and tabs for identity (name, description, icon, cover, tags, interests, and hubs), bits, apps, starter custom bots, and defaults (theme and flow connection style). Administrators can select a built-in color preset or paste a `tweakcn` CSS theme, add up to 20 starter custom bots (`server` or `desktop` hosted, with `flowpilot` excluded), and include apps with favorite and pin flags.

When an administrator links apps on `/admin/profiles`, saving records an approval marker (`approved_by` and `approved_at`) for any private app where the saving user is an app administrator. When a user instantiates a starter template via `POST /api/v1/profile/from-template`, the backend loads the template directly from the database (ignoring any client-supplied app or bot lists), auto-joins eligible free active non-bot apps that are public, request-access, or hold a still-valid private app admin approval, creates the configured starter custom bots scoped to that profile, and appends those new bot IDs to `hidden_bots` on the user's existing profiles so the starter crew only appears in the new workspace.

Editing a template does not rewrite existing user profiles. When hub starter templates exist, first-time web sign-ins open `/onboarding` so new users can choose one or more starter profiles (or start with an empty profile) instead of receiving a silent `"Default Profile"`. Existing web and desktop users can also browse and instantiate hub templates later from **Import hub profile** in the sidebar profile switcher (Desktop supports custom hub URLs when `NEXT_PUBLIC_API_URL` is unset). Each user profile with `home_layout` set to `null` continues following the admin-published `home_default_id`, while profiles with custom saved Home widgets keep their personal layout until reset. Unsaved drafts survive navigation within the running app, scoped to the backend, account, and template. Saving or explicitly discarding clears the draft; reloading the app clears this memory cache.

Each saved template links to `/admin/home?default=<template-id>`. Its home follows the main default until an administrator publishes a template default. Duplicating a template copies its presentation and starting configuration, while its new home initially follows the main default. Personal layouts, shortcuts, and private bits are not copied. A published template home must be reset to follow the main default before deleting its template.

Both apps use the shared editor. Desktop supplies a native HTTP upload function; the browser uses Fetch. Image uploads accept PNG, JPEG, and WebP up to 10 MiB and 4096 pixels per edge. Images are converted to WebP when the browser can encode it, with a PNG fallback for other engines, keeping their proportions, with a longest edge of 512 pixels for icons or 1600 pixels for covers. Administrators can also supply an HTTP(S) image URL. Failed uploads keep the previous image.

`WriteProfile` controls template edits and media uploads. `ReadProfile` allows browsing, and `WriteLandingPage` separately controls default homes. These administration operations require a reachable backend and its permissions, including in the desktop app. Desktop users can still use their local profiles without signing in.

Image upload URLs accept `?format=webp`, `png`, or `jpeg` and use the corresponding extension; requests without a format keep the existing WebP behavior. Template writes use the requested ID and return the saved profile. Validation bounds names to 120 characters, descriptions to 10,000 characters, bits and apps to 500 entries each, and tags, interests, and additional hubs to 50 entries each. Stored apps, settings, and theme values survive template round trips. Apply the [Home layout migration](/self-hosting/administration/home-layouts/) before using published defaults.

### Profile editor checks

Run the focused frontend checks with `bun test packages/ui/components/profile-templates`. The responsive browser fixture and verification script live in `tests/home-browser`.

The browser check uses the real list and editor with a local fixture backend. It verifies saved fields, uploads, search, failure recovery, draft restoration, duplication, deletion, and layouts at 390, 768, and 1480 pixels. Run it with `node tests/home-browser/profile-verify.mjs` while the fixture server is running. PNG encoding fallback is simulated in Chrome; this check does not upload to configured storage or run inside the native WebKit view.

## Related

- [Platform administration](/dev/platform-administration/)

