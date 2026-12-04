Create one status card definition and place it on two practice pages.

1. Open the app's **Widgets** workspace and create `Queue status card`.
2. In its builder, add a Card containing a Text heading and Text status. Give each a stable ID.
3. Expose the heading's content as a configurable property named `Card title`.
4. Place the widget on two scratch pages. Inspect the definition stored in each page's `widgetRefs`. An inserted page can retain this inline copy, so a later library edit does not by itself prove both pages updated. For this exercise, insert the finished definition before setting instance overrides.

## Give each instance its own title

The current Page Builder does not mount the per-instance inspector. Use Dev Mode to edit the inserted component's `exposedPropValues`. Keep its generated `instanceId`, `widgetId`, `appId` and the page's matching `widgetRefs` entry intact.

First find the exposed property's **ID** in the widget definition. Its label is for people; the ID is the key used by each instance. For example, a title property targeting the Text component could be:

```json
{
  "id": "card-title",
  "label": "Card title",
  "targetComponentId": "card-heading",
  "propertyPath": "content",
  "propType": "String"
}
```

These are example IDs. Use the actual ID generated for your property. In the first page's existing `widgetInstance` component, change only its values:

```json
"exposedPropValues": {
  "card-title": "Requests awaiting review"
}
```

Use `Requests completed` for the second page. The renderer turns the String override into the Text component's bound literal. Preview both pages: their headings should differ while they share the same widget definition. Remove the first override and confirm it returns to the definition's heading. If nothing changes, check the property ID, target component ID and `propertyPath` before changing the layout.

The fragment above belongs inside an existing component. It is not a complete Page document. Save a copy of the page JSON before editing.

A reusable button should emit a named Widget event. Define the action in **Settings → Events**. The button's action names the dispatcher and carries your event ID in context:

```json
{
  "name": "widget_event",
  "context": { "actionId": "refresh-queue" }
}
```

Replace `refresh-queue` with the defined event's ID. Each page instance then needs a matching entry in `actionBindings` supplied by its host. The current Page Builder does not provide that binding inspector. Keep the existing page-level Refresh button for this lab; an unbound Widget event cannot invoke its handler. On governed Pages, the host must also supply execution authorization. Copying an arbitrary flow ID into JSON does not grant it.

Check the card with an empty status, a long heading and a narrow container. Keep one definition; use instance properties for intended differences.
