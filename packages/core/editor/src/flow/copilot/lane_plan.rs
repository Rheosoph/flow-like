//! Which lane each call of a round runs in. Calls into one app share a lane and run one after
//! another, unless every call of the round into that app only reads: those spread over as many
//! lanes as the host lets that app run at once, still in the model's order within each lane.

use std::collections::BTreeMap;

use futures::future::join_all;

use super::*;

const APP_RUNTIME_LANE: &str = "app-runtime:";

/// The lane of each call, `None` for a call that may run beside anything. `calls` holds each
/// call's name and its arguments with references masked.
pub(super) async fn assign_lanes(
    bridge: &dyn PlatformToolBridge,
    calls: &[(&str, &Value)],
) -> Vec<Option<String>> {
    let mut lanes: Vec<Option<String>> = calls
        .iter()
        .map(|(name, arguments)| platform_tool_serialization_lane(name, arguments))
        .collect();
    let shared = shared_app_lanes(&lanes);
    if shared.is_empty() {
        return lanes;
    }
    let widths: HashMap<usize, usize> = join_all(shared.values().flatten().map(|&index| {
        let (name, arguments) = calls[index];
        async move { (index, bridge.side_by_side_reads(name, arguments).await) }
    }))
    .await
    .into_iter()
    .collect();
    spread(&mut lanes, shared, &widths);
    lanes
}

/// App lanes holding more than one call, each with its calls in round order.
fn shared_app_lanes(lanes: &[Option<String>]) -> BTreeMap<String, Vec<usize>> {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, lane) in lanes.iter().enumerate() {
        if let Some(lane) = lane
            .as_ref()
            .filter(|lane| lane.starts_with(APP_RUNTIME_LANE))
        {
            groups.entry(lane.clone()).or_default().push(index);
        }
    }
    groups.retain(|_, members| members.len() > 1);
    groups
}

/// Deals the calls of each all-read app lane round-robin over the narrowest width its calls allow.
fn spread(
    lanes: &mut [Option<String>],
    shared: BTreeMap<String, Vec<usize>>,
    widths: &HashMap<usize, usize>,
) {
    for (lane, members) in shared {
        let width = members
            .iter()
            .map(|index| widths.get(index).copied().unwrap_or(1))
            .min()
            .unwrap_or(1)
            .min(members.len());
        if width < 2 {
            continue;
        }
        for (position, index) in members.into_iter().enumerate() {
            lanes[index] = Some(format!("{lane}:reads:{}", position % width));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Answers each call's width by its event, and records what it was asked.
    struct Widths {
        by_event: HashMap<&'static str, usize>,
        asked: Mutex<Vec<String>>,
    }

    impl Widths {
        fn new(by_event: &[(&'static str, usize)]) -> Self {
            Self {
                by_event: by_event.iter().copied().collect(),
                asked: Mutex::new(Vec::new()),
            }
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl PlatformToolBridge for Widths {
        async fn call(&self, _tool_name: &str, _arguments: Value) -> String {
            String::new()
        }

        async fn side_by_side_reads(&self, _tool_name: &str, arguments: &Value) -> usize {
            let event = arguments["event_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            self.asked.lock().unwrap().push(event.clone());
            self.by_event.get(event.as_str()).copied().unwrap_or(1)
        }
    }

    fn event(app: &str, event: &str) -> Value {
        json!({"app_id": app, "event_id": event})
    }

    async fn lanes(bridge: &Widths, calls: &[(&str, Value)]) -> Vec<Option<String>> {
        let calls: Vec<(&str, &Value)> = calls.iter().map(|(name, args)| (*name, args)).collect();
        assign_lanes(bridge, &calls).await
    }

    #[tokio::test]
    async fn reads_into_one_app_spread_over_the_width_the_host_allows() {
        let bridge = Widths::new(&[("quote", 2), ("stock", 4)]);
        let calls = [
            ("call_app_event", event("shop", "quote")),
            ("call_app_event", event("shop", "stock")),
            ("call_app_event", event("shop", "quote")),
        ];
        let lanes = lanes(&bridge, &calls).await;
        assert_eq!(
            lanes,
            vec![
                Some("app-runtime:shop:reads:0".to_string()),
                Some("app-runtime:shop:reads:1".to_string()),
                Some("app-runtime:shop:reads:0".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn one_call_that_may_write_keeps_the_whole_app_in_order() {
        let bridge = Widths::new(&[("quote", 4)]);
        let calls = [
            ("call_app_event", event("shop", "quote")),
            ("call_app_event", event("shop", "reorder")),
            ("call_app_event", event("shop", "quote")),
        ];
        let lanes = lanes(&bridge, &calls).await;
        assert!(
            lanes
                .iter()
                .all(|lane| lane.as_deref() == Some("app-runtime:shop"))
        );
    }

    #[tokio::test]
    async fn a_lone_call_or_other_apps_ask_the_host_nothing() {
        let bridge = Widths::new(&[("quote", 4)]);
        let calls = [
            ("call_app_event", event("shop", "quote")),
            ("call_app_event", event("crm", "quote")),
            ("list_apps", json!({})),
        ];
        let lanes = lanes(&bridge, &calls).await;
        assert_eq!(
            lanes,
            vec![
                Some("app-runtime:shop".to_string()),
                Some("app-runtime:crm".to_string()),
                None,
            ]
        );
        assert!(bridge.asked().is_empty());
    }

    #[tokio::test]
    async fn the_default_host_runs_reads_into_one_app_one_after_another() {
        struct Plain;
        #[async_trait]
        impl PlatformToolBridge for Plain {
            async fn call(&self, _tool_name: &str, _arguments: Value) -> String {
                String::new()
            }
        }
        let calls = [
            ("call_app_event", event("shop", "quote")),
            ("call_app_event", event("shop", "quote")),
        ];
        let calls: Vec<(&str, &Value)> = calls.iter().map(|(name, args)| (*name, args)).collect();
        let lanes = assign_lanes(&Plain, &calls).await;
        assert!(
            lanes
                .iter()
                .all(|lane| lane.as_deref() == Some("app-runtime:shop"))
        );
    }
}
