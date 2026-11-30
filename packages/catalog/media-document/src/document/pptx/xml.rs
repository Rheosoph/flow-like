use std::collections::HashMap;

/// The highest numeric `id="…"` attribute in `xml`, or 0.
pub(crate) fn max_id(xml: &str) -> u32 {
    let mut max = 0u32;
    for cap in xml.match_indices("id=\"") {
        let rest = &xml[cap.0 + 4..];
        if let Some(end) = rest.find('"')
            && let Ok(n) = rest[..end].parse::<u32>()
        {
            max = max.max(n);
        }
    }
    max
}

/// The next unused `rIdN` in the relationships part at `rels_path`.
pub(crate) fn next_rel_id(files: &HashMap<String, Vec<u8>>, rels_path: &str) -> String {
    let mut max = 0u32;
    if let Some(data) = files.get(rels_path) {
        let content = String::from_utf8_lossy(data);
        for cap in content.match_indices("rId") {
            let rest = &content[cap.0 + 3..];
            if let Some(end) = rest.find('"')
                && let Ok(n) = rest[..end].parse::<u32>()
            {
                max = max.max(n);
            }
        }
    }
    format!("rId{}", max + 1)
}

pub(crate) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
