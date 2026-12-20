//! Azure block blobs as multipart uploads: parts are staged blocks under a SAS
//! URL, completion commits them with Put Block List. The upload id is ours; it
//! only names the blocks. Uncommitted blocks expire after seven days on their own.

use super::store_http::{client, content_length, parse_xml, success_body, transport_error};
use super::{CONTROL_REQUEST_TTL, PartPlan, PlannedPart, StagedPart};
use crate::error::ApiError;
use flow_like_storage::Path as FLPath;
use flow_like_storage::object_store::azure::MicrosoftAzure;
use flow_like_storage::object_store::signer::Signer;
use flow_like_types::base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flow_like_types::create_id;
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub(super) struct AzureBlob {
    store: Arc<MicrosoftAzure>,
    path: FLPath,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct BlockList {
    #[serde(default)]
    uncommitted_blocks: BlockSet,
}

#[derive(Deserialize, Default)]
struct BlockSet {
    #[serde(default, rename = "Block")]
    blocks: Vec<Block>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Block {
    name: String,
    size: u64,
}

impl AzureBlob {
    pub(super) fn new(store: Arc<MicrosoftAzure>, path: FLPath) -> Self {
        Self { store, path }
    }

    pub(super) fn create() -> String {
        create_id()
    }

    pub(super) async fn sign_parts(
        &self,
        upload_id: &str,
        parts: &[PlannedPart],
        ttl: Duration,
    ) -> Result<Vec<Url>, ApiError> {
        let sas = self.sas(Method::PUT, ttl).await?;
        Ok(parts
            .iter()
            .map(|part| {
                with_query(
                    &sas,
                    &[
                        ("comp", "block"),
                        ("blockid", &block_id(upload_id, part.number)),
                    ],
                )
            })
            .collect())
    }

    pub(super) async fn complete(
        &self,
        upload_id: &str,
        plan: &PartPlan,
        content_type: &str,
        disposition: &str,
    ) -> Result<(), ApiError> {
        const OPERATION: &str = "PutBlockList";
        let staged = self.staged_blocks(upload_id, plan).await?;
        if staged.is_empty() && self.head_size().await? == Some(plan.size) {
            return Ok(());
        }
        let ids = plan.verify(staged)?;

        let sas = self.sas(Method::PUT, CONTROL_REQUEST_TTL).await?;
        let response = client()
            .put(with_query(&sas, &[("comp", "blocklist")]))
            .header(reqwest::header::CONTENT_TYPE, "application/xml")
            .header("x-ms-blob-content-type", content_type)
            .header("x-ms-blob-content-disposition", disposition)
            .body(block_list_body(&ids))
            .send()
            .await
            .map_err(|error| transport_error(OPERATION, error))?;
        success_body(OPERATION, response).await.map(drop)
    }

    /// Our blocks among the uncommitted ones; anything else staged on the blob is ignored.
    async fn staged_blocks(
        &self,
        upload_id: &str,
        plan: &PartPlan,
    ) -> Result<Vec<StagedPart>, ApiError> {
        const OPERATION: &str = "GetBlockList";
        let sas = self.sas(Method::GET, CONTROL_REQUEST_TTL).await?;
        let response = client()
            .get(with_query(
                &sas,
                &[("comp", "blocklist"), ("blocklisttype", "uncommitted")],
            ))
            .send()
            .await
            .map_err(|error| transport_error(OPERATION, error))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        let body = success_body(OPERATION, response).await?;
        let list: BlockList = parse_xml(OPERATION, &body)?;
        let numbers: HashMap<String, u32> = (1..=plan.part_count)
            .map(|number| (block_id(upload_id, number), number))
            .collect();
        Ok(list
            .uncommitted_blocks
            .blocks
            .into_iter()
            .filter_map(|block| {
                let number = *numbers.get(&block.name)?;
                Some(StagedPart {
                    number,
                    size: block.size,
                    tag: block.name,
                })
            })
            .collect())
    }

    async fn head_size(&self) -> Result<Option<u64>, ApiError> {
        const OPERATION: &str = "GetBlobProperties";
        let sas = self.sas(Method::GET, CONTROL_REQUEST_TTL).await?;
        let response = client()
            .head(sas)
            .send()
            .await
            .map_err(|error| transport_error(OPERATION, error))?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            status if status.is_success() => Ok(content_length(&response)),
            status => Err(super::store_http::storage_error(OPERATION, status, "")),
        }
    }

    async fn sas(&self, method: Method, ttl: Duration) -> Result<Url, ApiError> {
        Ok(self.store.signed_url(method, &self.path, ttl).await?)
    }
}

/// Same length for every block of one upload, as Azure requires.
fn block_id(upload_id: &str, number: u32) -> String {
    BASE64.encode(format!("{upload_id}-{number:05}"))
}

fn with_query(url: &Url, pairs: &[(&str, &str)]) -> Url {
    let mut url = url.clone();
    url.query_pairs_mut().extend_pairs(pairs);
    url
}

fn block_list_body(ids: &[String]) -> String {
    let latest: String = ids
        .iter()
        .map(|id| {
            format!(
                "<Latest>{}</Latest>",
                quick_xml::escape::escape(id.as_str())
            )
        })
        .collect();
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><BlockList>{latest}</BlockList>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_ids_share_one_length_per_upload() {
        let upload_id = "upload123";
        let lengths: Vec<usize> = [1, 9, 320]
            .into_iter()
            .map(|number| block_id(upload_id, number).len())
            .collect();
        assert!(lengths.windows(2).all(|pair| pair[0] == pair[1]));
        assert_ne!(block_id(upload_id, 1), block_id(upload_id, 2));
    }

    #[test]
    fn block_ids_are_query_encoded_on_the_sas_url() {
        let sas = Url::parse("https://acct.blob.core.windows.net/c/tmp/a.bin?sv=2022&sig=a%2Bb%3D")
            .unwrap();
        let url = with_query(&sas, &[("comp", "block"), ("blockid", "ab+/=")]);
        assert_eq!(
            url.query(),
            Some("sv=2022&sig=a%2Bb%3D&comp=block&blockid=ab%2B%2F%3D")
        );
    }

    #[test]
    fn uncommitted_blocks_parse_from_the_block_list() {
        let body = r#"<?xml version="1.0" encoding="utf-8"?>
<BlockList><CommittedBlocks /><UncommittedBlocks><Block><Name>YQ==</Name><Size>16</Size></Block><Block><Name>Yg==</Name><Size>4</Size></Block></UncommittedBlocks></BlockList>"#;
        let list: BlockList = parse_xml("GetBlockList", body).unwrap();
        let blocks: Vec<(&str, u64)> = list
            .uncommitted_blocks
            .blocks
            .iter()
            .map(|block| (block.name.as_str(), block.size))
            .collect();
        assert_eq!(blocks, vec![("YQ==", 16), ("Yg==", 4)]);

        let empty: BlockList = parse_xml(
            "GetBlockList",
            "<BlockList><UncommittedBlocks /></BlockList>",
        )
        .unwrap();
        assert!(empty.uncommitted_blocks.blocks.is_empty());
    }

    #[test]
    fn block_list_body_names_every_block_in_order() {
        assert_eq!(
            block_list_body(&["YQ==".into(), "Yg==".into()]),
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><BlockList><Latest>YQ==</Latest><Latest>Yg==</Latest></BlockList>"
        );
    }
}
