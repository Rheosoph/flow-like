//! How busy the nodes that may run slots are, from the cluster's metrics API.
//!
//! Requests say little about a shared slot: its runs mostly wait, so the
//! scheduler sees room where the CPU is in fact taken. The manager starts no
//! slot beyond the warm reserve while every eligible node is past the
//! threshold, and new runners prefer the nodes with the most CPU left.
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const INTERVAL: Duration = Duration::from_secs(15);
/// A reading older than this is ignored, so a stalled poll never pins pressure.
const STALE: Duration = Duration::from_secs(60);
/// The highest preference a cool node gets; an operator's affinity may outweigh it.
const MAX_WEIGHT: f64 = 80.0;
const PREFERRED_NODES: usize = 16;

#[derive(Default)]
pub struct Placement {
    pub pressure: bool,
    /// Nodes below the threshold with their scheduling weight, coolest first.
    pub cool: Vec<(String, u32)>,
    at: Option<Instant>,
}

impl Placement {
    pub fn current(&self) -> bool {
        self.at.is_some_and(|at| at.elapsed() < STALE)
    }
}

pub fn label_selector(node_selector: &Value) -> String {
    node_selector
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_str().map(|value| format!("{key}={value}")))
        .collect::<Vec<_>>()
        .join(",")
}

/// Cores of a Kubernetes CPU quantity such as `3950m`, `2` or `123456789n`.
pub fn cores(quantity: &str) -> Option<f64> {
    let quantity = quantity.trim();
    let (number, scale) = match quantity.char_indices().last()? {
        (index, 'n') => (&quantity[..index], 1e-9),
        (index, 'u') => (&quantity[..index], 1e-6),
        (index, 'm') => (&quantity[..index], 1e-3),
        _ => (quantity, 1.0),
    };
    let cores = number.parse::<f64>().ok()? * scale;
    (cores.is_finite() && cores >= 0.0).then_some(cores)
}

fn tolerated(taint: &Value, tolerations: &Value) -> bool {
    let effect = taint["effect"].as_str().unwrap_or_default();
    if effect == "PreferNoSchedule" {
        return true;
    }
    tolerations
        .as_array()
        .into_iter()
        .flatten()
        .any(|toleration| {
            let key = toleration["key"].as_str().unwrap_or_default();
            let exists = toleration["operator"].as_str() == Some("Exists");
            let key_matches = if key.is_empty() {
                exists
            } else {
                Some(key) == taint["key"].as_str()
            };
            let value_matches = exists
                || toleration["value"].as_str().unwrap_or_default()
                    == taint["value"].as_str().unwrap_or_default();
            let effect_matches = toleration["effect"]
                .as_str()
                .is_none_or(|wanted| wanted.is_empty() || wanted == effect);
            key_matches && value_matches && effect_matches
        })
}

fn eligible(node: &Value, tolerations: &Value) -> bool {
    let ready = node["status"]["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|condition| condition["type"] == "Ready" && condition["status"] == "True");
    ready
        && node["spec"]["unschedulable"].as_bool() != Some(true)
        && node["spec"]["taints"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|taint| tolerated(taint, tolerations))
}

/// The placement the nodes call for, or `None` when no eligible node reported its use.
pub fn assess(
    nodes: &[Value],
    usage: &[Value],
    tolerations: &Value,
    threshold: f64,
) -> Option<Placement> {
    let mut busy: Vec<(String, f64)> = nodes
        .iter()
        .filter(|node| eligible(node, tolerations))
        .filter_map(|node| {
            let name = node["metadata"]["name"].as_str()?;
            let allocatable = cores(node["status"]["allocatable"]["cpu"].as_str()?)?;
            let used = usage
                .iter()
                .find(|metrics| metrics["metadata"]["name"].as_str() == Some(name))
                .and_then(|metrics| cores(metrics["usage"]["cpu"].as_str()?))?;
            (allocatable > 0.0).then(|| (name.to_owned(), used / allocatable))
        })
        .collect();
    if busy.is_empty() {
        return None;
    }
    busy.sort_by(|a, b| a.1.total_cmp(&b.1));
    let cool: Vec<(String, u32)> = busy
        .into_iter()
        .filter(|(_, share)| *share < threshold)
        .take(PREFERRED_NODES)
        .map(|(name, share)| {
            let headroom = 1.0 - share / threshold;
            (
                name,
                (headroom * MAX_WEIGHT).ceil().clamp(1.0, MAX_WEIGHT) as u32,
            )
        })
        .collect();
    Some(Placement {
        pressure: cool.is_empty(),
        cool,
        at: Some(Instant::now()),
    })
}

/// Adds a preference for the cool nodes to a Pod, beside the operator's own affinity.
pub fn prefer(pod: &mut Value, cool: &[(String, u32)]) {
    if cool.is_empty() {
        return;
    }
    let spec = &mut pod["spec"];
    if !spec["affinity"].is_object() {
        spec["affinity"] = json!({});
    }
    let node_affinity = &mut spec["affinity"]["nodeAffinity"];
    if !node_affinity.is_object() {
        *node_affinity = json!({});
    }
    let preferred = &mut node_affinity["preferredDuringSchedulingIgnoredDuringExecution"];
    if !preferred.is_array() {
        *preferred = json!([]);
    }
    let terms = preferred.as_array_mut().expect("preferred node terms");
    terms.extend(cool.iter().map(|(name, weight)| {
        json!({"weight":weight,"preference":{"matchFields":[{"key":"metadata.name","operator":"In","values":[name]}]}})
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, cpu: &str, taints: Value) -> Value {
        json!({
            "metadata":{"name":name},
            "spec":{"taints":taints},
            "status":{"allocatable":{"cpu":cpu},"conditions":[{"type":"Ready","status":"True"}]}
        })
    }

    fn used(name: &str, cpu: &str) -> Value {
        json!({"metadata":{"name":name},"usage":{"cpu":cpu}})
    }

    #[test]
    fn cpu_quantities_parse_in_every_unit() {
        assert_eq!(cores("4"), Some(4.0));
        assert_eq!(cores("3950m"), Some(3.95));
        assert!((cores("1500000000n").unwrap() - 1.5).abs() < 1e-12);
        assert!((cores("250000u").unwrap() - 0.25).abs() < 1e-12);
        assert_eq!(cores("0.5"), Some(0.5));
        assert_eq!(cores(""), None);
        assert_eq!(cores("-1"), None);
        assert_eq!(cores("lots"), None);
    }

    #[test]
    fn a_selector_lists_the_string_labels() {
        assert_eq!(
            label_selector(&json!({"flow-like.io/execution":"true","zone":"a"})),
            "flow-like.io/execution=true,zone=a"
        );
        assert_eq!(label_selector(&json!({})), "");
    }

    #[test]
    fn busy_nodes_raise_pressure_and_cool_ones_are_preferred_by_headroom() {
        let embedding =
            json!([{"key":"flow-like.io/dedicated","value":"embedding","effect":"NoSchedule"}]);
        let nodes = [
            node("a", "4", json!([])),
            node("b", "4", json!([])),
            node("gpu", "8", embedding.clone()),
        ];
        let hot = [used("a", "3800m"), used("b", "3700m"), used("gpu", "1000m")];
        let without = assess(&nodes, &hot, &json!([]), 0.85).unwrap();
        assert!(without.pressure, "an untolerated node is no way out");
        let tolerations = json!([{"key":"flow-like.io/dedicated","operator":"Equal","value":"embedding","effect":"NoSchedule"}]);
        let with = assess(&nodes, &hot, &tolerations, 0.85).unwrap();
        assert!(!with.pressure);
        assert_eq!(with.cool.len(), 1);
        assert_eq!(with.cool[0].0, "gpu");
        let calm = [used("a", "400m"), used("b", "2000m"), used("gpu", "1000m")];
        let placement = assess(&nodes, &calm, &tolerations, 0.85).unwrap();
        let names: Vec<_> = placement
            .cool
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names, ["a", "gpu", "b"]);
        assert!(placement.cool[0].1 > placement.cool[2].1);
        assert!(
            placement
                .cool
                .iter()
                .all(|(_, weight)| (1..=80).contains(weight))
        );
    }

    #[test]
    fn unknown_use_and_unready_nodes_are_not_assessed() {
        let mut cordoned = node("a", "4", json!([]));
        cordoned["spec"]["unschedulable"] = true.into();
        assert!(assess(&[cordoned], &[used("a", "1")], &json!([]), 0.85).is_none());
        assert!(assess(&[node("b", "4", json!([]))], &[], &json!([]), 0.85).is_none());
        let wildcard = json!([{"operator":"Exists"}]);
        let tainted = node("c", "4", json!([{"key":"x","effect":"NoExecute"}]));
        assert!(assess(&[tainted], &[used("c", "1")], &wildcard, 0.85).is_some());
    }

    #[test]
    fn preferences_join_the_operators_affinity() {
        let mut pod = json!({"spec":{"affinity":{"nodeAffinity":{"preferredDuringSchedulingIgnoredDuringExecution":[{"weight":30,"preference":{}}]}}}});
        prefer(&mut pod, &[("a".into(), 70)]);
        let terms = &pod["spec"]["affinity"]["nodeAffinity"]["preferredDuringSchedulingIgnoredDuringExecution"];
        assert_eq!(terms.as_array().unwrap().len(), 2);
        assert_eq!(terms[1]["preference"]["matchFields"][0]["values"][0], "a");
        let mut bare = json!({"spec":{}});
        prefer(&mut bare, &[]);
        assert!(bare["spec"].get("affinity").is_none());
        prefer(&mut bare, &[("b".into(), 5)]);
        assert_eq!(
            bare["spec"]["affinity"]["nodeAffinity"]["preferredDuringSchedulingIgnoredDuringExecution"]
                [0]["weight"],
            5
        );
    }
}
