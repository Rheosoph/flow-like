//! Describe what the selected draft would change in the fork. Never include
//! a pin value, a variable value, or user-authored document content here.

use super::{board, widget_content};
use flow_like_types::{Result, proto};

pub(super) trait Summary {
    fn summary(&self, before: Option<&Self>) -> Result<String>;
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn labels(changes: &[(bool, &str)]) -> String {
    changes
        .iter()
        .filter_map(|(changed, name)| changed.then_some(*name))
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Summary for proto::Board {
    fn summary(&self, before: Option<&Self>) -> Result<String> {
        let Some(before) = before else {
            let nodes = self.nodes.len()
                + self
                    .layers
                    .values()
                    .map(|layer| layer.nodes.len())
                    .sum::<usize>();
            let vars = self.variables.len()
                + self
                    .layers
                    .values()
                    .map(|layer| layer.variables.len())
                    .sum::<usize>();
            return Ok(format!(
                "{} · {}",
                count(nodes, "node"),
                count(vars, "variable")
            ));
        };
        let old = board::comparable(before);
        let new = board::comparable(self);
        let mut added = 0;
        let mut edited = 0;
        let mut visit = |previous: Option<&proto::Node>, current: &proto::Node| match previous {
            None => added += 1,
            Some(node) if node != current => edited += 1,
            _ => {}
        };
        for (id, node) in &new.nodes {
            visit(old.nodes.get(id), node);
        }
        for (layer_id, layer) in &new.layers {
            let previous = old.layers.get(layer_id);
            for (id, node) in &layer.nodes {
                visit(previous.and_then(|l| l.nodes.get(id)), node);
            }
        }
        let fields = labels(&[
            (new.name != old.name, "Name"),
            (new.description != old.description, "Description"),
            (new.variables != old.variables, "Variables"),
            (new.comments != old.comments, "Comments"),
            (new.layers != old.layers, "Layers"),
            (new.refs != old.refs, "References"),
        ]);
        let mut summary = Vec::new();
        if added > 0 {
            summary.push(format!("{} added", count(added, "node")));
        }
        if edited > 0 {
            summary.push(format!("{} changed", count(edited, "node")));
        }
        if !fields.is_empty() {
            summary.push(fields);
        }
        Ok(summary.join(" · "))
    }
}

impl Summary for proto::Page {
    fn summary(&self, before: Option<&Self>) -> Result<String> {
        let Some(old) = before else {
            return Ok(format!(
                "{} · {}",
                count(self.components.len(), "component"),
                count(self.widget_refs.len(), "embedded widget")
            ));
        };
        Ok(labels(&[
            (self.name != old.name, "Name"),
            (self.title != old.title, "Title"),
            (self.route != old.route, "Route"),
            (self.meta != old.meta, "Metadata"),
            (
                self.canvas_settings != old.canvas_settings || self.layout_type != old.layout_type,
                "Layout and styling",
            ),
            (
                self.content != old.content || self.components != old.components,
                "Components",
            ),
            (self.widget_refs != old.widget_refs, "Embedded widgets"),
            (self.no_cache != old.no_cache, "Page cache"),
            (
                self.attached_element_id != old.attached_element_id
                    || self.on_load_event_id != old.on_load_event_id
                    || self.on_unload_event_id != old.on_unload_event_id
                    || self.on_interval_event_id != old.on_interval_event_id
                    || self.on_interval_seconds != old.on_interval_seconds,
                "Workflow triggers",
            ),
        ]))
    }
}

impl Summary for Vec<u8> {
    fn summary(&self, before: Option<&Self>) -> Result<String> {
        let new = widget_content(self)?;
        let Some(old) = before else {
            let size = |key: &str| new[key].as_array().map_or(0, Vec::len);
            return Ok(format!(
                "{} · {}",
                count(size("components"), "component"),
                count(size("actions"), "action")
            ));
        };
        let old = widget_content(old)?;
        let changed = |keys: &[&str]| keys.iter().any(|key| old.get(*key) != new.get(*key));
        Ok(labels(&[
            (changed(&["name"]), "Name"),
            (changed(&["description"]), "Description"),
            (changed(&["rootComponentId", "components"]), "Components"),
            (changed(&["dataModel"]), "Data model"),
            (
                changed(&["exposedProps", "customizationOptions"]),
                "Customization options",
            ),
            (changed(&["actions"]), "Actions"),
            (changed(&["catalogId", "thumbnail", "tags"]), "Metadata"),
        ]))
    }
}
