use flow_like::flow::{
    execution::{ExecutionEnvironment, context::ExecutionContext},
    node::{Node, NodeLogic},
    pin::ValueType,
    variable::VariableType,
};
use flow_like_catalog_core::FlowPath;
use flow_like_types::{Value, anyhow, async_trait, json};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[crate::register_node]
#[derive(Default)]
pub struct FilesAddedEventNode;

impl FilesAddedEventNode {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct ReportedFile {
    path: String,
    size: u64,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct FilesAdded {
    folder: String,
    files: Vec<ReportedFile>,
    #[serde(default)]
    truncated: bool,
}

/// A file added to the watched folder.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct AddedFile {
    /// The file in the app's storage, for file and document nodes
    path: FlowPath,
    /// File name as it appears in the app's storage
    name: String,
    /// Size in bytes when the file was added
    size: i64,
}

fn files_added(payload: Option<&Value>) -> flow_like_types::Result<FilesAdded> {
    let payload = payload
        .filter(|payload| payload.is_object())
        .ok_or_else(|| anyhow!("Files Added to Folder payload must be an object"))?;
    let added: FilesAdded = json::from_value(payload.clone())
        .map_err(|error| anyhow!("Invalid Files Added to Folder payload: {error}"))?;
    if let Some(empty) = added.files.iter().find(|file| file.path.trim().is_empty()) {
        return Err(anyhow!(
            "Files Added to Folder payload lists a file without a path (size {})",
            empty.size
        ));
    }
    Ok(added)
}

/// The reported files as storage paths below the app's upload directory `dir`.
fn added_files(dir: &FlowPath, files: Vec<ReportedFile>) -> Vec<AddedFile> {
    files
        .into_iter()
        .map(|file| {
            let path = FlowPath::new(
                format!("{}/{}", dir.path, file.path),
                dir.store_ref.clone(),
                dir.cache_store_ref.clone(),
            );
            let name = flow_like_storage::display_file_name(&path.object_path())
                .unwrap_or_else(|| file.path.clone());
            AddedFile {
                path,
                name,
                size: i64::try_from(file.size).unwrap_or(i64::MAX),
            }
        })
        .collect()
}

fn display_folder(folder: &str) -> String {
    folder
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| flow_like_storage::decode_path_segment(segment).into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[async_trait]
impl NodeLogic for FilesAddedEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "events_files_added",
            "Files Added to Folder Event",
            "Run a server workflow when files are added to a folder of this app's storage, instead of checking the folder on a schedule. Uploads, files flows write and files written again under the same name start it. While a run is queued or running, files added meanwhile start one follow-up run when it ends that lists them, and an Event that starts more than 120 runs in an hour pauses until the hour ends. Storage does not say which run wrote a file, so files a run of this Event writes into its own folder start it once more: write results to another folder. On self-hosted Docker and Kubernetes servers new files are found every 15 minutes.",
            "Events",
        );
        node.set_flowscript_name("events", "filesAdded");
        node.add_icon("/flow/icons/event.svg");
        node.set_start(true);
        node.set_version(1);
        node.set_effects(&[]);
        node.add_output_pin(
            "exec_out",
            "Output",
            "Run when files were added to the folder",
            VariableType::Execution,
        );
        node.add_output_pin(
            "folder",
            "Folder",
            "The watched folder below the storage root; empty for the root",
            VariableType::String,
        );
        node.add_output_pin(
            "files",
            "Files",
            "The added files, oldest first. For a follow-up run, every file added while the previous run ran",
            VariableType::Struct,
        )
        .set_schema::<AddedFile>()
        .set_value_type(ValueType::Array);
        node.add_output_pin(
            "truncated",
            "Truncated",
            "True when more files were added than one run lists (500); list the folder to find the rest",
            VariableType::Boolean,
        );
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        if context.execution_environment() != ExecutionEnvironment::Server {
            return Err(anyhow!(
                "Files Added to Folder Events only run on the server"
            ));
        }
        let added = files_added(context.get_payload().await?.payload.as_ref())?;
        let dir = FlowPath::from_upload_dir(context).await?;
        let files = added_files(&dir, added.files);
        context
            .set_pin_value("folder", json::json!(display_folder(&added.folder)))
            .await?;
        context.set_pin_value("files", json::json!(files)).await?;
        context
            .set_pin_value("truncated", json::json!(added.truncated))
            .await?;
        let exec_out = context.get_pin_by_name("exec_out").await?;
        context.activate_exec_pin_ref(&exec_out).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::flow::pin::PinType;
    use flow_like_types::json::json;

    #[test]
    fn reported_files_become_storage_paths_below_the_upload_directory() {
        let added = files_added(Some(&json!({
            "folder": "%C3%9Cbersicht/2026",
            "files": [
                {"path": "%C3%9Cbersicht/2026/report%231.pdf", "size": 42},
                {"path": "%C3%9Cbersicht/2026/b.txt", "size": 1}
            ],
            "truncated": true
        })))
        .unwrap();
        assert!(added.truncated);
        assert_eq!(display_folder(&added.folder), "Übersicht/2026");
        let dir = FlowPath::new(
            "apps/app-1/upload".into(),
            "dirs__upload_apps/app-1/upload".into(),
            Some("cache".into()),
        );
        let files = added_files(&dir, added.files);
        assert_eq!(
            files[0].path.path,
            "apps/app-1/upload/%C3%9Cbersicht/2026/report%231.pdf"
        );
        assert_eq!(files[0].path.store_ref, dir.store_ref);
        assert_eq!(files[0].path.cache_store_ref.as_deref(), Some("cache"));
        assert_eq!(
            (files[0].name.as_str(), files[0].size),
            ("report#1.pdf", 42)
        );
        assert_eq!(files[1].name, "b.txt");

        let escaped = added_files(
            &dir,
            vec![ReportedFile {
                path: "../../other/x".into(),
                size: 1,
            }],
        );
        assert!(escaped[0].path.path.starts_with("apps/app-1/upload/"));
        assert!(!escaped[0].path.path.contains("/../"));
    }

    #[test]
    fn the_root_folder_and_an_empty_list_are_valid() {
        let added = files_added(Some(&json!({"folder": "", "files": []}))).unwrap();
        assert_eq!(display_folder(&added.folder), "");
        assert!(added.files.is_empty() && !added.truncated);
    }

    #[test]
    fn a_malformed_payload_is_rejected() {
        assert!(files_added(None).is_err());
        for payload in [
            json!("inbox"),
            json!({}),
            json!({"folder": "inbox"}),
            json!({"folder": "inbox", "files": [{"path": "", "size": 1}]}),
            json!({"folder": "inbox", "files": [{"path": "a", "size": -1}]}),
        ] {
            assert!(files_added(Some(&payload)).is_err(), "{payload}");
        }
    }

    #[test]
    fn the_node_is_a_server_start_node_with_one_pin_per_field() {
        let node = FilesAddedEventNode.get_node();
        assert_eq!(node.start, Some(true));
        assert_eq!(node.version, Some(1));
        assert_eq!(node.effects.as_ref().map(Vec::len), Some(0));
        let mut pins: Vec<_> = node
            .pins
            .values()
            .map(|pin| {
                (
                    pin.name.as_str(),
                    pin.data_type.clone(),
                    pin.pin_type.clone(),
                )
            })
            .collect();
        pins.sort_by(|a, b| a.0.cmp(b.0));
        assert_eq!(
            pins,
            [
                ("exec_out", VariableType::Execution, PinType::Output),
                ("files", VariableType::Struct, PinType::Output),
                ("folder", VariableType::String, PinType::Output),
                ("truncated", VariableType::Boolean, PinType::Output),
            ]
        );
    }
}
