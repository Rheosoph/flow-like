// Realtime — FlowScript node declarations (generated, do not edit).
// One `function` per catalog node, grouped by FlowScript namespace. Call a node as
// `ns::alias({ pin: value })`, or write `use ns::*` once at the top of a .flow file and
// call `alias({ pin: value })`. Leading inputs may also be passed positionally, in
// declaration order, before the named object: `ns::alias(a, b, { pin: value })`. A
// `this: T` parameter marks the receiver pin: such a node is also a method on that value
// (`x.alias(...)`, remaining inputs positional or named).
// JSDoc tags carry the node type (`@node`), the receiver pin (`@receiver`) and the legacy
// camelCase spelling (`@alias`), which is still accepted.

declare namespace realtime {
    // === Realtime ===

    /**
     * Send a JSON value from a live server Event to subscribers of an app channel. The channel must allow this Event to publish.
     * @node publish_realtime_message @alias publishRealtimeMessage
     * @param name — Name of a channel that allows workflow messages in this app
     * @param data (optional) — JSON value to send, up to 16 KiB when encoded
     * @param flowUserSub (optional) — For personal channels, choose an app member. Interactive runs default to the member who started the run. Unattended runs require a member. Leave empty for shared channels.
     * @impure has side effects / drives control flow
     */
    function publish({ name: string, data?: any, flowUserSub?: string }): void;
}
