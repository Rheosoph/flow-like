---
title: Manage Flows
description: Find workflows, inspect their bindings and checks, and open recent executions.
sidebar:
  order: 25
---

Open an App's **Flows** workspace to find its workflows and see how they are
used. Enable [Developer Mode](/start/developer-mode/) if Flows is absent from
the navigation. Your role also needs permission to read the App's Flows.

![The Flows workspace with a Flow card, score columns, and the Executions rail](../../../assets/AppBoards.webp)

## Find or create a Flow

Search by Flow, Page, or Event name, then use the sort controls to order the
results. Open a Flow to edit its graph in [Studio](/studio/overview/). Use the
new-Flow action to create another workflow; creation and deletion require
write permission.

Each card combines several kinds of information:

| Area | What to inspect |
| --- | --- |
| **Identity and stage** | Which workflow this is and its development stage. A stage label does not publish a snapshot by itself. |
| **Checks** | A grade from A to F with open findings across Privacy, Security, Governance, Reliability, Performance, and Cost. |
| **Profile** | What the Flow does: uses AI, calls external models, handles personal data, takes untrusted input, acts on its own. |
| **Bindings and pages** | Events and Pages using the Flow, including pinned/latest targets, paused entry points, and available activity. |
| **Composition** | The node families and building blocks present in the workflow. |

The grade is the most severe open finding. Findings come from checks over the
whole Flow, not from the nodes it uses: personal data sent to a model your
organization has not reviewed, a model call that untrusted content can steer
while it holds private data and a way out, an AI decision that acts without a
person's approval in a high-risk App, runs that fail often or are slow.
Using AI is part of the profile and does not lower the grade by itself.

Each finding names the node it concerns and where its data comes from. An
administrator can accept a risk or mark a finding as a false positive in
Governance; accepted findings stop counting towards the grade until they
expire. A grade does not establish that the Flow meets your own requirements,
and some checks need context that only exists online: model approvals and run
history are not available for local Apps.

## Follow a binding

A Flow can have several configured [Events](/apps/events/). Check whether each
uses **Latest** or a numbered version before editing a workflow used by others.
Latest follows draft changes; a pinned target keeps its selected snapshot.
Open the binding to inspect the Event's configuration, or open a linked Page
to work on its interface.

The [versioning guide](/studio/versioning/) explains snapshots. Use
[Event releases](/apps/event-releases/) when testing and changing a live target.

## Inspect execution activity

The **Executions** rail shows recent runs available to your account. Select an
entry to locate its Flow card, then open the Flow and its Runs panel to inspect
logs. Empty activity, unavailable data, and missing permissions need different
responses: an unavailable list is not proof that a Flow has never run.

For a step-by-step failed-run exercise, see [Logging and debugging](/studio/logging/).
