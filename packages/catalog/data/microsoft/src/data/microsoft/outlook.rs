use super::{
    graph::{graph_error_message, graph_get_json, graph_get_paginated_values},
    provider::{MICROSOFT_PROVIDER_ID, MicrosoftGraphProvider},
};
use flow_like::flow::execution::egress::GuardedHttpClient;
use flow_like::flow::{
    execution::{LogLevel, context::ExecutionContext},
    node::{Node, NodeLogic},
    pin::{PinOptions, ValueType},
    variable::VariableType,
};
use flow_like_catalog_core::{Attachment, FlowPath, read_file_attachments};
use flow_like_types::{JsonSchema, Value, async_trait, json::json, reqwest};
use serde::{Deserialize, Serialize};

/// sendMail carries attachments inline in a single request, which Graph caps at 4 MB;
/// base64 adds a third to their size.
const SEND_MAIL_FILE_BYTES: u64 = 3 * 1024 * 1024;

// Shared nodes carry their own scope declarations, so personal-mail boards keep
// requesting only Mail.Read or Mail.Send.
fn shared_mail_node(mut node: Node, name: &str, title: &str, alias: &str, scope: &str) -> Node {
    node.name = name.to_owned();
    node.friendly_name = title.to_owned();
    node.description = format!(
        "{title} in a mailbox delegated to the signed-in user. Exchange mailbox permissions are also required."
    );
    node.category = "Data/Microsoft/Outlook/Shared Mailboxes".to_owned();
    node.set_flowscript_name("microsoft.outlook.shared", alias);
    node.set_version(1);
    node.required_oauth_scopes = None;
    node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec![scope]);
    node.add_input_pin(
        "mailbox",
        "Mailbox UPN",
        "User principal name of the shared mailbox. It may differ from its primary email address.",
        VariableType::String,
    );
    node
}

fn shared_mailbox_address(value: &str) -> flow_like_types::Result<&str> {
    let value = value.trim();
    let parts: Vec<_> = value.split('@').collect();
    if value.len() > 320
        || parts.len() != 2
        || parts.iter().any(|part| part.is_empty())
        || value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#'))
    {
        return Err(flow_like_types::anyhow!(
            "Enter the shared mailbox's email address"
        ));
    }
    Ok(value)
}

fn outlook_mail_url(
    provider: &MicrosoftGraphProvider,
    mailbox: Option<&str>,
    suffix: &str,
) -> String {
    match mailbox {
        Some(address) => provider.api_url(&format!(
            "/users/{}{}",
            urlencoding::encode(address),
            suffix
        )),
        None => provider.api_url(&format!("/me{suffix}")),
    }
}

fn apply_mailbox_sender(payload: &mut Value, mailbox: Option<&str>) {
    if let Some(address) = mailbox {
        payload["message"]["from"] = json!({ "emailAddress": { "address": address } });
    }
}

// =============================================================================
// Outlook Types
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OutlookMailFolder {
    pub id: String,
    pub display_name: String,
    pub parent_folder_id: Option<String>,
    pub child_folder_count: i64,
    pub unread_item_count: i64,
    pub total_item_count: i64,
}

fn parse_mail_folder(folder: &Value) -> Option<OutlookMailFolder> {
    Some(OutlookMailFolder {
        id: folder["id"].as_str()?.to_string(),
        display_name: folder["displayName"].as_str()?.to_string(),
        parent_folder_id: folder["parentFolderId"].as_str().map(String::from),
        child_folder_count: folder["childFolderCount"].as_i64().unwrap_or(0),
        unread_item_count: folder["unreadItemCount"].as_i64().unwrap_or(0),
        total_item_count: folder["totalItemCount"].as_i64().unwrap_or(0),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OutlookEmailAddress {
    pub name: Option<String>,
    pub address: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OutlookMessage {
    pub id: String,
    pub subject: Option<String>,
    pub body_preview: Option<String>,
    pub body_content: Option<String>,
    pub body_content_type: Option<String>,
    pub from: Option<OutlookEmailAddress>,
    pub to_recipients: Vec<OutlookEmailAddress>,
    pub cc_recipients: Vec<OutlookEmailAddress>,
    pub received_date_time: Option<String>,
    pub sent_date_time: Option<String>,
    pub has_attachments: bool,
    pub is_read: bool,
    pub is_draft: bool,
    pub importance: Option<String>,
    pub web_link: Option<String>,
}

fn parse_email_address(addr: &Value) -> Option<OutlookEmailAddress> {
    Some(OutlookEmailAddress {
        name: addr["emailAddress"]["name"].as_str().map(String::from),
        address: addr["emailAddress"]["address"].as_str()?.to_string(),
    })
}

fn parse_message(msg: &Value) -> Option<OutlookMessage> {
    let to_recipients = msg["toRecipients"]
        .as_array()
        .map(|arr| arr.iter().filter_map(parse_email_address).collect())
        .unwrap_or_default();

    let cc_recipients = msg["ccRecipients"]
        .as_array()
        .map(|arr| arr.iter().filter_map(parse_email_address).collect())
        .unwrap_or_default();

    Some(OutlookMessage {
        id: msg["id"].as_str()?.to_string(),
        subject: msg["subject"].as_str().map(String::from),
        body_preview: msg["bodyPreview"].as_str().map(String::from),
        body_content: msg["body"]["content"].as_str().map(String::from),
        body_content_type: msg["body"]["contentType"].as_str().map(String::from),
        from: parse_email_address(&msg["from"]),
        to_recipients,
        cc_recipients,
        received_date_time: msg["receivedDateTime"].as_str().map(String::from),
        sent_date_time: msg["sentDateTime"].as_str().map(String::from),
        has_attachments: msg["hasAttachments"].as_bool().unwrap_or(false),
        is_read: msg["isRead"].as_bool().unwrap_or(false),
        is_draft: msg["isDraft"].as_bool().unwrap_or(false),
        importance: msg["importance"].as_str().map(String::from),
        web_link: msg["webLink"].as_str().map(String::from),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OutlookAttachment {
    pub id: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub size: i64,
    pub is_inline: bool,
    pub content_id: Option<String>,
    pub content_location: Option<String>,
    pub attachment_type: Option<String>,
    pub data: Vec<u8>,
}

fn parse_attachment(attachment: &Value) -> Option<OutlookAttachment> {
    use base64::{Engine, engine::general_purpose::STANDARD};

    Some(OutlookAttachment {
        id: attachment["id"].as_str()?.to_string(),
        filename: attachment["name"].as_str().map(String::from),
        content_type: attachment["contentType"].as_str().map(String::from),
        size: attachment["size"].as_i64().unwrap_or(0),
        is_inline: attachment["isInline"].as_bool().unwrap_or(false),
        content_id: attachment["contentId"].as_str().map(String::from),
        content_location: attachment["contentLocation"].as_str().map(String::from),
        attachment_type: attachment["@odata.type"]
            .as_str()
            .map(|value| value.trim_start_matches("#microsoft.graph.").to_string()),
        data: attachment["contentBytes"]
            .as_str()
            .and_then(|value| STANDARD.decode(value).ok())
            .unwrap_or_default(),
    })
}

async fn attachments_value(
    context: &ExecutionContext,
    attachments: Vec<OutlookAttachment>,
) -> Value {
    let mut values = Vec::with_capacity(attachments.len());
    for mut attachment in attachments {
        let data = std::mem::take(&mut attachment.data);
        let mut value = json!(attachment);
        value["data"] = context.bytes_value(data).await;
        values.push(value);
    }
    Value::Array(values)
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OutlookCalendarEvent {
    pub id: String,
    pub subject: Option<String>,
    pub body_preview: Option<String>,
    pub body_content: Option<String>,
    pub start_date_time: Option<String>,
    pub start_time_zone: Option<String>,
    pub end_date_time: Option<String>,
    pub end_time_zone: Option<String>,
    pub location: Option<String>,
    pub is_all_day: bool,
    pub is_cancelled: bool,
    pub is_organizer: bool,
    pub organizer_name: Option<String>,
    pub organizer_email: Option<String>,
    pub web_link: Option<String>,
}

fn parse_calendar_event(event: &Value) -> Option<OutlookCalendarEvent> {
    Some(OutlookCalendarEvent {
        id: event["id"].as_str()?.to_string(),
        subject: event["subject"].as_str().map(String::from),
        body_preview: event["bodyPreview"].as_str().map(String::from),
        body_content: event["body"]["content"].as_str().map(String::from),
        start_date_time: event["start"]["dateTime"].as_str().map(String::from),
        start_time_zone: event["start"]["timeZone"].as_str().map(String::from),
        end_date_time: event["end"]["dateTime"].as_str().map(String::from),
        end_time_zone: event["end"]["timeZone"].as_str().map(String::from),
        location: event["location"]["displayName"].as_str().map(String::from),
        is_all_day: event["isAllDay"].as_bool().unwrap_or(false),
        is_cancelled: event["isCancelled"].as_bool().unwrap_or(false),
        is_organizer: event["isOrganizer"].as_bool().unwrap_or(false),
        organizer_name: event["organizer"]["emailAddress"]["name"]
            .as_str()
            .map(String::from),
        organizer_email: event["organizer"]["emailAddress"]["address"]
            .as_str()
            .map(String::from),
        web_link: event["webLink"].as_str().map(String::from),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OutlookContact {
    pub id: String,
    pub display_name: Option<String>,
    pub given_name: Option<String>,
    pub surname: Option<String>,
    pub email_addresses: Vec<String>,
    pub mobile_phone: Option<String>,
    pub business_phones: Vec<String>,
    pub company_name: Option<String>,
    pub job_title: Option<String>,
}

fn parse_contact(contact: &Value) -> Option<OutlookContact> {
    let email_addresses = contact["emailAddresses"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e["address"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let business_phones = contact["businessPhones"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|p| p.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    Some(OutlookContact {
        id: contact["id"].as_str()?.to_string(),
        display_name: contact["displayName"].as_str().map(String::from),
        given_name: contact["givenName"].as_str().map(String::from),
        surname: contact["surname"].as_str().map(String::from),
        email_addresses,
        mobile_phone: contact["mobilePhone"].as_str().map(String::from),
        business_phones,
        company_name: contact["companyName"].as_str().map(String::from),
        job_title: contact["jobTitle"].as_str().map(String::from),
    })
}

// =============================================================================
// List Mail Folders Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct ListOutlookMailFoldersNode {}

impl ListOutlookMailFoldersNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for ListOutlookMailFoldersNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_list_mail_folders",
            "List Mail Folders",
            "List Outlook mail folders",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "listMailFolders");
        node.set_effects(super::READ_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin(
            "folders",
            "Folders",
            "List of mail folders",
            VariableType::Struct,
        )
        .set_value_type(ValueType::Array)
        .set_schema::<OutlookMailFolder>();
        node.add_output_pin("count", "Count", "Number of folders", VariableType::Integer);
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Mail.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        self.run_for_mailbox(context, None).await
    }
}

impl ListOutlookMailFoldersNode {
    async fn run_for_mailbox(
        &self,
        context: &mut ExecutionContext,
        mailbox: Option<&str>,
    ) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;

        let client = GuardedHttpClient::new(context.execution_environment())?;
        match graph_get_paginated_values(
            &client,
            &provider,
            outlook_mail_url(&provider, mailbox, "/mailFolders"),
        )
        .await
        {
            Ok(values) => {
                let folders = values
                    .iter()
                    .filter_map(parse_mail_folder)
                    .collect::<Vec<_>>();

                let count = folders.len() as i64;
                context.set_pin_value("folders", json!(folders)).await?;
                context.set_pin_value("count", json!(count)).await?;
                context.activate_exec_pin("exec_out").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// List Messages Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct ListOutlookMessagesNode {}

impl ListOutlookMessagesNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for ListOutlookMessagesNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_list_messages",
            "List Messages",
            "List Outlook email messages",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "listMessages");
        node.set_effects(super::READ_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin(
            "folder_id",
            "Folder ID",
            "Mail folder ID or well-known name. Empty lists all messages; use inbox for Inbox.",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "filter",
            "Filter",
            "OData filter (e.g., 'isRead eq false')",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "top",
            "Top",
            "Maximum messages to return",
            VariableType::Integer,
        )
        .set_default_value(Some(json!(25)));

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin(
            "messages",
            "Messages",
            "List of email messages",
            VariableType::Struct,
        )
        .set_value_type(ValueType::Array)
        .set_schema::<OutlookMessage>();
        node.add_output_pin(
            "count",
            "Count",
            "Number of messages",
            VariableType::Integer,
        );
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Mail.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        self.run_for_mailbox(context, None).await
    }
}

impl ListOutlookMessagesNode {
    async fn run_for_mailbox(
        &self,
        context: &mut ExecutionContext,
        mailbox: Option<&str>,
    ) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let folder_id: String = context.evaluate_pin("folder_id").await.unwrap_or_default();
        let filter: String = context.evaluate_pin("filter").await.unwrap_or_default();
        let top: i64 = context.evaluate_pin("top").await.unwrap_or(25);

        let base_url = if folder_id.is_empty() {
            outlook_mail_url(&provider, mailbox, "/messages")
        } else {
            outlook_mail_url(
                &provider,
                mailbox,
                &format!("/mailFolders/{}/messages", urlencoding::encode(&folder_id)),
            )
        };

        let mut query_params = vec![
            ("$top".to_string(), top.to_string()),
            ("$orderby".to_string(), "receivedDateTime desc".to_string()),
        ];
        if !filter.is_empty() {
            query_params.push(("$filter".to_string(), filter));
        }
        let url = reqwest::Url::parse_with_params(&base_url, query_params)?;

        let client = GuardedHttpClient::new(context.execution_environment())?;
        match graph_get_paginated_values(&client, &provider, url.to_string()).await {
            Ok(values) => {
                let messages = values.iter().filter_map(parse_message).collect::<Vec<_>>();

                let count = messages.len() as i64;
                context.set_pin_value("messages", json!(messages)).await?;
                context.set_pin_value("count", json!(count)).await?;
                context.activate_exec_pin("exec_out").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// Get Message Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct GetOutlookMessageNode {}

impl GetOutlookMessageNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for GetOutlookMessageNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_get_message",
            "Get Message",
            "Get a single Outlook email message by ID",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "getMessage");
        node.set_effects(super::READ_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin(
            "message_id",
            "Message ID",
            "The message ID",
            VariableType::String,
        );

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin(
            "message",
            "Message",
            "The email message",
            VariableType::Struct,
        )
        .set_schema::<OutlookMessage>();
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Mail.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        self.run_for_mailbox(context, None).await
    }
}

impl GetOutlookMessageNode {
    async fn run_for_mailbox(
        &self,
        context: &mut ExecutionContext,
        mailbox: Option<&str>,
    ) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let message_id: String = context.evaluate_pin("message_id").await?;

        let url = outlook_mail_url(
            &provider,
            mailbox,
            &format!("/messages/{}", urlencoding::encode(&message_id)),
        );

        let client = GuardedHttpClient::new(context.execution_environment())?;
        match graph_get_json(&client, &provider, url).await {
            Ok(body) => {
                if let Some(message) = parse_message(&body) {
                    context.set_pin_value("message", json!(message)).await?;
                    context.activate_exec_pin("exec_out").await?;
                } else {
                    context
                        .set_pin_value("error_message", json!("Failed to parse message"))
                        .await?;
                    context.activate_exec_pin("error").await?;
                }
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// Get Message Attachments Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct GetOutlookMessageAttachmentsNode {}

impl GetOutlookMessageAttachmentsNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for GetOutlookMessageAttachmentsNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_get_message_attachments",
            "Get Message Attachments",
            "Fetch attachments for an Outlook message",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "getMessageAttachments");
        node.set_effects(super::READ_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin(
            "message",
            "Message",
            "Outlook message from List Messages or Get Message",
            VariableType::Struct,
        )
        .set_schema::<OutlookMessage>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin(
            "attachments",
            "Attachments",
            "List of message attachments",
            VariableType::Struct,
        )
        .set_value_type(ValueType::Array)
        .set_schema::<OutlookAttachment>();
        node.add_output_pin(
            "count",
            "Count",
            "Number of attachments",
            VariableType::Integer,
        );
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Mail.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        self.run_for_mailbox(context, None).await
    }
}

impl GetOutlookMessageAttachmentsNode {
    async fn run_for_mailbox(
        &self,
        context: &mut ExecutionContext,
        mailbox: Option<&str>,
    ) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let message: OutlookMessage = context.evaluate_pin("message").await?;

        let url = outlook_mail_url(
            &provider,
            mailbox,
            &format!("/messages/{}/attachments", urlencoding::encode(&message.id)),
        );

        let client = GuardedHttpClient::new(context.execution_environment())?;
        match graph_get_paginated_values(&client, &provider, url).await {
            Ok(values) => {
                let attachments = values
                    .iter()
                    .filter_map(parse_attachment)
                    .collect::<Vec<_>>();

                let count = attachments.len() as i64;
                let attachments = attachments_value(context, attachments).await;
                context.set_pin_value("attachments", attachments).await?;
                context.set_pin_value("count", json!(count)).await?;
                context.activate_exec_pin("exec_out").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

#[crate::register_node]
#[derive(Default)]
pub struct OutlookAttachmentFieldsNode {}

impl OutlookAttachmentFieldsNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for OutlookAttachmentFieldsNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_attachment_fields",
            "Attachment → Fields",
            "Access Outlook attachment fields and bytes",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "attachmentToFields");
        node.set_effects(&[]);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin(
            "attachment",
            "Attachment",
            "Outlook attachment struct",
            VariableType::Struct,
        )
        .set_schema::<OutlookAttachment>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_output_pin("id", "ID", "Attachment ID", VariableType::String);
        node.add_output_pin(
            "filename",
            "Filename",
            "Attachment filename",
            VariableType::String,
        );
        node.add_output_pin(
            "content_type",
            "Content Type",
            "Attachment MIME type",
            VariableType::String,
        );
        node.add_output_pin(
            "size",
            "Size",
            "Attachment size in bytes",
            VariableType::Integer,
        );
        node.add_output_pin(
            "is_inline",
            "Is Inline",
            "Whether the attachment is inline",
            VariableType::Boolean,
        );
        node.add_output_pin(
            "content_id",
            "Content ID",
            "Inline content ID",
            VariableType::String,
        );
        node.add_output_pin(
            "content_location",
            "Content Location",
            "Inline content location",
            VariableType::String,
        );
        node.add_output_pin(
            "attachment_type",
            "Attachment Type",
            "Graph attachment type",
            VariableType::String,
        );
        node.add_output_pin("data", "Data", "Raw attachment bytes", VariableType::Byte)
            .set_value_type(ValueType::Array);

        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let attachment: OutlookAttachment = context.evaluate_pin("attachment").await?;

        context.set_pin_value("id", json!(attachment.id)).await?;
        context
            .set_pin_value("filename", json!(attachment.filename))
            .await?;
        context
            .set_pin_value("content_type", json!(attachment.content_type))
            .await?;
        context
            .set_pin_value("size", json!(attachment.size))
            .await?;
        context
            .set_pin_value("is_inline", json!(attachment.is_inline))
            .await?;
        context
            .set_pin_value("content_id", json!(attachment.content_id))
            .await?;
        context
            .set_pin_value("content_location", json!(attachment.content_location))
            .await?;
        context
            .set_pin_value("attachment_type", json!(attachment.attachment_type))
            .await?;
        context.set_pin_bytes("data", attachment.data).await?;

        Ok(())
    }
}

// =============================================================================
// Send Message Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct SendOutlookMessageNode {}

impl SendOutlookMessageNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for SendOutlookMessageNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_send_message",
            "Send Message",
            "Send an email through Outlook",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "sendMessage");
        node.set_effects(super::SEND_EFFECTS);
        node.add_icon("/flow/icons/outlook.svg");
        node.set_version(2);

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin(
            "to",
            "To",
            "Recipient email addresses (comma-separated)",
            VariableType::String,
        );
        node.add_input_pin(
            "cc",
            "CC",
            "CC recipients (comma-separated)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin("subject", "Subject", "Email subject", VariableType::String);
        node.add_input_pin("body", "Body", "Email body content", VariableType::String);
        node.add_input_pin(
            "is_html",
            "Is HTML",
            "Whether the body is HTML content",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(false)));
        node.add_input_pin(
            "attachments",
            "Attachments",
            "Outlook attachments to include, such as those from Get Message Attachments",
            VariableType::Struct,
        )
        .set_schema::<OutlookAttachment>()
        .set_value_type(ValueType::Array)
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin(
            "save_to_sent_items",
            "Save to Sent Items",
            "Save the message to Sent Items folder",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(true)));
        node.add_input_pin(
            "files",
            "Files",
            "Files to attach, together at most 3 MiB",
            VariableType::Struct,
        )
        .set_schema::<FlowPath>()
        .set_value_type(ValueType::Array)
        .set_options(PinOptions::new().set_enforce_schema(true).build())
        .set_default_value(Some(json!([])));

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Mail.Send"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        self.run_for_mailbox(context, None, None).await
    }
}

impl SendOutlookMessageNode {
    async fn run_for_mailbox(
        &self,
        context: &mut ExecutionContext,
        mailbox: Option<&str>,
        sender: Option<&str>,
    ) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let to: String = context.evaluate_pin("to").await?;
        let cc: String = context.evaluate_pin("cc").await.unwrap_or_default();
        let subject: String = context.evaluate_pin("subject").await?;
        let body: String = context.evaluate_pin("body").await?;
        let is_html: bool = context.evaluate_pin("is_html").await.unwrap_or(false);
        let attachments: Vec<OutlookAttachment> = context
            .evaluate_pin("attachments")
            .await
            .unwrap_or_default();
        let files: Vec<FlowPath> = context.evaluate_pin("files").await.unwrap_or_default();
        let save_to_sent: bool = context
            .evaluate_pin("save_to_sent_items")
            .await
            .unwrap_or(true);

        let without_data = attachments_without_data(&attachments);
        if !without_data.is_empty() {
            let message = format!(
                "Outlook sendMail JSON only supports file attachments with bytes. These attachments do not include file data: {}",
                without_data.join(", ")
            );
            return fail_send(context, &message).await;
        }
        let files = match read_file_attachments(context, &files, SEND_MAIL_FILE_BYTES).await {
            Ok(files) => files,
            Err(error) => {
                return fail_send(context, &format!("Cannot attach the files: {error}")).await;
            }
        };

        let content_type = if is_html { "HTML" } else { "Text" };
        let mut message_payload = json!({
            "message": {
                "subject": subject,
                "body": {
                    "contentType": content_type,
                    "content": body
                },
                "toRecipients": email_recipients(&to),
                "ccRecipients": email_recipients(&cc),
                "attachments": graph_attachments(attachments, files)
            },
            "saveToSentItems": save_to_sent
        });

        apply_mailbox_sender(&mut message_payload, sender);
        let url = outlook_mail_url(&provider, mailbox, "/sendMail");

        let client = GuardedHttpClient::new(context.execution_environment())?;
        let response = client
            .post(&url)?
            .header("Authorization", format!("Bearer {}", provider.access_token))
            .header("Content-Type", "application/json")
            .json(&message_payload)
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() => context.activate_exec_pin("exec_out").await,
            Ok(resp) => fail_send(context, &graph_error_message(resp).await).await,
            Err(e) => fail_send(context, &format!("Request failed: {}", e)).await,
        }
    }
}

async fn fail_send(context: &mut ExecutionContext, message: &str) -> flow_like_types::Result<()> {
    context.log_message(message, LogLevel::Error);
    context
        .set_pin_value("error_message", json!(message))
        .await?;
    context.activate_exec_pin("error").await
}

fn email_recipients(addresses: &str) -> Vec<Value> {
    addresses
        .split(',')
        .map(str::trim)
        .filter(|address| !address.is_empty())
        .map(|address| json!({ "emailAddress": { "address": address } }))
        .collect()
}

fn attachments_without_data(attachments: &[OutlookAttachment]) -> Vec<String> {
    attachments
        .iter()
        .filter(|attachment| attachment.data.is_empty())
        .map(|attachment| {
            attachment
                .filename
                .clone()
                .unwrap_or_else(|| attachment.id.clone())
        })
        .collect()
}

fn graph_attachments(attachments: Vec<OutlookAttachment>, files: Vec<Attachment>) -> Vec<Value> {
    use base64::{Engine, engine::general_purpose::STANDARD};

    attachments
        .into_iter()
        .map(|attachment| {
            json!({
                "@odata.type": "#microsoft.graph.fileAttachment",
                "name": attachment.filename.unwrap_or_else(|| "attachment.bin".to_string()),
                "contentType": attachment.content_type.unwrap_or_else(|| "application/octet-stream".to_string()),
                "contentBytes": STANDARD.encode(&attachment.data),
                "isInline": attachment.is_inline,
                "contentId": attachment.content_id,
            })
        })
        .chain(files.into_iter().map(|file| {
            json!({
                "@odata.type": "#microsoft.graph.fileAttachment",
                "name": file.filename,
                "contentType": file.content_type,
                "contentBytes": STANDARD.encode(&file.data),
            })
        }))
        .collect()
}

// =============================================================================
// List Calendar Events Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct ListOutlookCalendarEventsNode {}

impl ListOutlookCalendarEventsNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for ListOutlookCalendarEventsNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_list_calendar_events",
            "List Calendar Events",
            "List Outlook calendar events",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "listCalendarEvents");
        node.set_effects(super::READ_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin(
            "start_date_time",
            "Start DateTime",
            "Start of time range (ISO 8601 format)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "end_date_time",
            "End DateTime",
            "End of time range (ISO 8601 format)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "top",
            "Top",
            "Maximum events to return",
            VariableType::Integer,
        )
        .set_default_value(Some(json!(50)));

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin(
            "events",
            "Events",
            "List of calendar events",
            VariableType::Struct,
        )
        .set_value_type(ValueType::Array)
        .set_schema::<OutlookCalendarEvent>();
        node.add_output_pin("count", "Count", "Number of events", VariableType::Integer);
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Calendars.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let start_date_time: String = context
            .evaluate_pin("start_date_time")
            .await
            .unwrap_or_default();
        let end_date_time: String = context
            .evaluate_pin("end_date_time")
            .await
            .unwrap_or_default();
        let top: i64 = context.evaluate_pin("top").await.unwrap_or(50);

        let url = if !start_date_time.is_empty() && !end_date_time.is_empty() {
            reqwest::Url::parse_with_params(
                &provider.api_url("/me/calendarView"),
                [
                    ("startDateTime", start_date_time),
                    ("endDateTime", end_date_time),
                    ("$top", top.to_string()),
                ],
            )?
        } else {
            reqwest::Url::parse_with_params(
                &provider.api_url("/me/events"),
                [
                    ("$top", top.to_string()),
                    ("$orderby", "start/dateTime".to_string()),
                ],
            )?
        };

        let client = GuardedHttpClient::new(context.execution_environment())?;
        match graph_get_paginated_values(&client, &provider, url.to_string()).await {
            Ok(values) => {
                let events = values
                    .iter()
                    .filter_map(parse_calendar_event)
                    .collect::<Vec<_>>();

                let count = events.len() as i64;
                context.set_pin_value("events", json!(events)).await?;
                context.set_pin_value("count", json!(count)).await?;
                context.activate_exec_pin("exec_out").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// List Contacts Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct ListOutlookContactsNode {}

impl ListOutlookContactsNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for ListOutlookContactsNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_list_contacts",
            "List Contacts",
            "List Outlook contacts",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "listContacts");
        node.set_effects(super::READ_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin(
            "search",
            "Search",
            "Search term to filter contacts",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "top",
            "Top",
            "Maximum contacts to return",
            VariableType::Integer,
        )
        .set_default_value(Some(json!(100)));

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin(
            "contacts",
            "Contacts",
            "List of contacts",
            VariableType::Struct,
        )
        .set_value_type(ValueType::Array)
        .set_schema::<OutlookContact>();
        node.add_output_pin(
            "count",
            "Count",
            "Number of contacts",
            VariableType::Integer,
        );
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Contacts.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let search: String = context.evaluate_pin("search").await.unwrap_or_default();
        let top: i64 = context.evaluate_pin("top").await.unwrap_or(100);

        let mut query_params = vec![("$top".to_string(), top.to_string())];
        if !search.is_empty() {
            query_params.push(("$search".to_string(), format!("\"{}\"", search)));
        }
        let url = reqwest::Url::parse_with_params(&provider.api_url("/me/contacts"), query_params)?;

        let client = GuardedHttpClient::new(context.execution_environment())?;
        match graph_get_paginated_values(&client, &provider, url.to_string()).await {
            Ok(values) => {
                let contacts = values.iter().filter_map(parse_contact).collect::<Vec<_>>();

                let count = contacts.len() as i64;
                context.set_pin_value("contacts", json!(contacts)).await?;
                context.set_pin_value("count", json!(count)).await?;
                context.activate_exec_pin("exec_out").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// Create Calendar Event Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct CreateOutlookCalendarEventNode {}

impl CreateOutlookCalendarEventNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for CreateOutlookCalendarEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_create_calendar_event",
            "Create Calendar Event",
            "Create a new Outlook calendar event",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "createCalendarEvent");
        node.set_effects(super::EVENT_INVITE_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin("subject", "Subject", "Event subject", VariableType::String);
        node.add_input_pin(
            "body",
            "Body",
            "Event description (HTML)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "start_date_time",
            "Start DateTime",
            "Start date/time (ISO format)",
            VariableType::String,
        );
        node.add_input_pin(
            "end_date_time",
            "End DateTime",
            "End date/time (ISO format)",
            VariableType::String,
        );
        node.add_input_pin(
            "time_zone",
            "Time Zone",
            "Time zone (e.g., 'UTC', 'Pacific Standard Time')",
            VariableType::String,
        )
        .set_default_value(Some(json!("UTC")));
        node.add_input_pin(
            "location",
            "Location",
            "Event location",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "attendees",
            "Attendees",
            "Comma-separated email addresses",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "is_all_day",
            "Is All Day",
            "Whether this is an all-day event",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(false)));
        node.add_input_pin(
            "is_online_meeting",
            "Is Online Meeting",
            "Create as Teams meeting",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(false)));
        node.add_input_pin(
            "importance",
            "Importance",
            "Event importance",
            VariableType::String,
        )
        .set_default_value(Some(json!("normal")))
        .set_options(
            PinOptions::new()
                .set_valid_values(vec![
                    "low".to_string(),
                    "normal".to_string(),
                    "high".to_string(),
                ])
                .build(),
        );

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin("event", "Event", "Created event", VariableType::Struct)
            .set_schema::<OutlookCalendarEvent>();
        node.add_output_pin(
            "event_id",
            "Event ID",
            "Created event ID",
            VariableType::String,
        );
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Calendars.ReadWrite"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let subject: String = context.evaluate_pin("subject").await?;
        let body: String = context.evaluate_pin("body").await.unwrap_or_default();
        let start_date_time: String = context.evaluate_pin("start_date_time").await?;
        let end_date_time: String = context.evaluate_pin("end_date_time").await?;
        let time_zone: String = context
            .evaluate_pin("time_zone")
            .await
            .unwrap_or_else(|_| "UTC".to_string());
        let location: String = context.evaluate_pin("location").await.unwrap_or_default();
        let attendees: String = context.evaluate_pin("attendees").await.unwrap_or_default();
        let is_all_day: bool = context.evaluate_pin("is_all_day").await.unwrap_or(false);
        let is_online_meeting: bool = context
            .evaluate_pin("is_online_meeting")
            .await
            .unwrap_or(false);
        let importance: String = context
            .evaluate_pin("importance")
            .await
            .unwrap_or_else(|_| "normal".to_string());

        let mut event_payload = json!({
            "subject": subject,
            "start": {
                "dateTime": start_date_time,
                "timeZone": time_zone
            },
            "end": {
                "dateTime": end_date_time,
                "timeZone": time_zone
            },
            "isAllDay": is_all_day,
            "importance": importance
        });

        if !body.is_empty() {
            event_payload["body"] = json!({
                "contentType": "HTML",
                "content": body
            });
        }

        if !location.is_empty() {
            event_payload["location"] = json!({
                "displayName": location
            });
        }

        if !attendees.is_empty() {
            let attendee_list: Vec<Value> = attendees
                .split(',')
                .map(|email| email.trim())
                .filter(|email| !email.is_empty())
                .map(|email| {
                    json!({
                        "emailAddress": { "address": email },
                        "type": "required"
                    })
                })
                .collect();
            event_payload["attendees"] = json!(attendee_list);
        }

        if is_online_meeting {
            event_payload["isOnlineMeeting"] = json!(true);
            event_payload["onlineMeetingProvider"] = json!("teamsForBusiness");
        }

        let url = provider.api_url("/me/events");

        let client = GuardedHttpClient::new(context.execution_environment())?;
        let response = client
            .post(&url)?
            .header("Authorization", format!("Bearer {}", provider.access_token))
            .header("Content-Type", "application/json")
            .json(&event_payload)
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() => {
                let body: Value = resp.json().await?;
                let event_id = body["id"].as_str().unwrap_or_default().to_string();
                if let Some(event) = parse_calendar_event(&body) {
                    context.set_pin_value("event", json!(event)).await?;
                    context.set_pin_value("event_id", json!(event_id)).await?;
                    context.activate_exec_pin("exec_out").await?;
                } else {
                    context
                        .set_pin_value("error_message", json!("Failed to parse created event"))
                        .await?;
                    context.activate_exec_pin("error").await?;
                }
            }
            Ok(resp) => {
                let error = graph_error_message(resp).await;
                context.set_pin_value("error_message", json!(error)).await?;
                context.activate_exec_pin("error").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(format!("Request failed: {}", e)))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// Update Calendar Event Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct UpdateOutlookCalendarEventNode {}

impl UpdateOutlookCalendarEventNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for UpdateOutlookCalendarEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_update_calendar_event",
            "Update Calendar Event",
            "Update an existing Outlook calendar event",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "updateCalendarEvent");
        node.set_effects(super::EVENT_INVITE_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin(
            "event_id",
            "Event ID",
            "ID of the event to update",
            VariableType::String,
        );
        node.add_input_pin(
            "subject",
            "Subject",
            "New subject (empty to keep)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "body",
            "Body",
            "New body (empty to keep)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "start_date_time",
            "Start DateTime",
            "New start (empty to keep)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "end_date_time",
            "End DateTime",
            "New end (empty to keep)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "time_zone",
            "Time Zone",
            "Time zone for dates",
            VariableType::String,
        )
        .set_default_value(Some(json!("UTC")));
        node.add_input_pin(
            "location",
            "Location",
            "New location (empty to keep)",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin("event", "Event", "Updated event", VariableType::Struct)
            .set_schema::<OutlookCalendarEvent>();
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Calendars.ReadWrite"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let event_id: String = context.evaluate_pin("event_id").await?;
        let subject: String = context.evaluate_pin("subject").await.unwrap_or_default();
        let body: String = context.evaluate_pin("body").await.unwrap_or_default();
        let start_date_time: String = context
            .evaluate_pin("start_date_time")
            .await
            .unwrap_or_default();
        let end_date_time: String = context
            .evaluate_pin("end_date_time")
            .await
            .unwrap_or_default();
        let time_zone: String = context
            .evaluate_pin("time_zone")
            .await
            .unwrap_or_else(|_| "UTC".to_string());
        let location: String = context.evaluate_pin("location").await.unwrap_or_default();

        let mut event_payload = json!({});

        if !subject.is_empty() {
            event_payload["subject"] = json!(subject);
        }
        if !body.is_empty() {
            event_payload["body"] = json!({
                "contentType": "HTML",
                "content": body
            });
        }
        if !start_date_time.is_empty() {
            event_payload["start"] = json!({
                "dateTime": start_date_time,
                "timeZone": time_zone
            });
        }
        if !end_date_time.is_empty() {
            event_payload["end"] = json!({
                "dateTime": end_date_time,
                "timeZone": time_zone
            });
        }
        if !location.is_empty() {
            event_payload["location"] = json!({ "displayName": location });
        }

        let url = provider.api_url(&format!("/me/events/{}", event_id));

        let client = GuardedHttpClient::new(context.execution_environment())?;
        let response = client
            .patch(&url)?
            .header("Authorization", format!("Bearer {}", provider.access_token))
            .header("Content-Type", "application/json")
            .json(&event_payload)
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() => {
                let body: Value = resp.json().await?;
                if let Some(event) = parse_calendar_event(&body) {
                    context.set_pin_value("event", json!(event)).await?;
                    context.activate_exec_pin("exec_out").await?;
                } else {
                    context
                        .set_pin_value("error_message", json!("Failed to parse updated event"))
                        .await?;
                    context.activate_exec_pin("error").await?;
                }
            }
            Ok(resp) => {
                let error = graph_error_message(resp).await;
                context.set_pin_value("error_message", json!(error)).await?;
                context.activate_exec_pin("error").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(format!("Request failed: {}", e)))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// Delete Calendar Event Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct DeleteOutlookCalendarEventNode {}

impl DeleteOutlookCalendarEventNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for DeleteOutlookCalendarEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_delete_calendar_event",
            "Delete Calendar Event",
            "Delete an Outlook calendar event",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "deleteCalendarEvent");
        node.set_effects(super::WRITE_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin(
            "event_id",
            "Event ID",
            "ID of the event to delete",
            VariableType::String,
        );

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Calendars.ReadWrite"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let event_id: String = context.evaluate_pin("event_id").await?;

        let url = provider.api_url(&format!("/me/events/{}", event_id));

        let client = GuardedHttpClient::new(context.execution_environment())?;
        let response = client
            .delete(&url)?
            .header("Authorization", format!("Bearer {}", provider.access_token))
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 204 => {
                context.activate_exec_pin("exec_out").await?;
            }
            Ok(resp) => {
                let error = graph_error_message(resp).await;
                context.set_pin_value("error_message", json!(error)).await?;
                context.activate_exec_pin("error").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(format!("Request failed: {}", e)))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// Get Calendar Event Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct GetOutlookCalendarEventNode {}

impl GetOutlookCalendarEventNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for GetOutlookCalendarEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_get_calendar_event",
            "Get Calendar Event",
            "Get a single Outlook calendar event by ID",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "getCalendarEvent");
        node.set_effects(super::READ_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin(
            "event_id",
            "Event ID",
            "ID of the event",
            VariableType::String,
        );

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin("event", "Event", "The calendar event", VariableType::Struct)
            .set_schema::<OutlookCalendarEvent>();
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Calendars.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let event_id: String = context.evaluate_pin("event_id").await?;

        let url = provider.api_url(&format!("/me/events/{}", event_id));

        let client = GuardedHttpClient::new(context.execution_environment())?;
        let response = client
            .get(&url)?
            .header("Authorization", format!("Bearer {}", provider.access_token))
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() => {
                let body: Value = resp.json().await?;
                if let Some(event) = parse_calendar_event(&body) {
                    context.set_pin_value("event", json!(event)).await?;
                    context.activate_exec_pin("exec_out").await?;
                } else {
                    context
                        .set_pin_value("error_message", json!("Failed to parse event"))
                        .await?;
                    context.activate_exec_pin("error").await?;
                }
            }
            Ok(resp) => {
                let error = graph_error_message(resp).await;
                context.set_pin_value("error_message", json!(error)).await?;
                context.activate_exec_pin("error").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(format!("Request failed: {}", e)))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// RSVP Calendar Event Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct RsvpOutlookCalendarEventNode {}

impl RsvpOutlookCalendarEventNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for RsvpOutlookCalendarEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_rsvp_calendar_event",
            "RSVP Calendar Event",
            "Accept, decline, or tentatively accept a calendar event invitation",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "rsvpCalendarEvent");
        node.set_effects(super::SEND_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin(
            "event_id",
            "Event ID",
            "ID of the event",
            VariableType::String,
        );
        node.add_input_pin(
            "response",
            "Response",
            "Your response",
            VariableType::String,
        )
        .set_default_value(Some(json!("accept")))
        .set_options(
            PinOptions::new()
                .set_valid_values(vec![
                    "accept".to_string(),
                    "tentativelyAccept".to_string(),
                    "decline".to_string(),
                ])
                .build(),
        );
        node.add_input_pin(
            "comment",
            "Comment",
            "Optional comment to send with response",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_input_pin(
            "send_response",
            "Send Response",
            "Whether to send a response to the organizer",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(true)));

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Calendars.ReadWrite"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let event_id: String = context.evaluate_pin("event_id").await?;
        let response: String = context
            .evaluate_pin("response")
            .await
            .unwrap_or_else(|_| "accept".to_string());
        let comment: String = context.evaluate_pin("comment").await.unwrap_or_default();
        let send_response: bool = context.evaluate_pin("send_response").await.unwrap_or(true);

        let url = provider.api_url(&format!("/me/events/{}/{}", event_id, response));

        let payload = json!({
            "comment": comment,
            "sendResponse": send_response
        });

        let client = GuardedHttpClient::new(context.execution_environment())?;
        let response = client
            .post(&url)?
            .header("Authorization", format!("Bearer {}", provider.access_token))
            .header("Content-Type", "application/json")
            .json(&payload)
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 202 => {
                context.activate_exec_pin("exec_out").await?;
            }
            Ok(resp) => {
                let error = graph_error_message(resp).await;
                context.set_pin_value("error_message", json!(error)).await?;
                context.activate_exec_pin("error").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(format!("Request failed: {}", e)))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

// =============================================================================
// Forward Calendar Event Node
// =============================================================================

#[crate::register_node]
#[derive(Default)]
pub struct ForwardOutlookCalendarEventNode {}

impl ForwardOutlookCalendarEventNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for ForwardOutlookCalendarEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "data_microsoft_outlook_forward_calendar_event",
            "Forward Calendar Event",
            "Forward a calendar event to other recipients",
            "Data/Microsoft/Outlook",
        );
        node.set_flowscript_name("microsoft.outlook", "forwardCalendarEvent");
        node.set_effects(super::SEND_EFFECTS);
        node.set_version(1);
        node.add_icon("/flow/icons/outlook.svg");

        node.add_input_pin("exec_in", "Input", "Trigger", VariableType::Execution);
        node.add_input_pin(
            "provider",
            "Provider",
            "Microsoft Graph provider",
            VariableType::Struct,
        )
        .set_schema::<MicrosoftGraphProvider>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());
        node.add_input_pin(
            "event_id",
            "Event ID",
            "ID of the event to forward",
            VariableType::String,
        );
        node.add_input_pin(
            "to_recipients",
            "To Recipients",
            "Comma-separated email addresses",
            VariableType::String,
        );
        node.add_input_pin(
            "comment",
            "Comment",
            "Optional comment to include",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));

        node.add_output_pin("exec_out", "Success", "", VariableType::Execution);
        node.add_output_pin("error", "Error", "", VariableType::Execution);
        node.add_output_pin("error_message", "Error Message", "", VariableType::String);

        node.add_required_oauth_scopes(MICROSOFT_PROVIDER_ID, vec!["Calendars.Read"]);
        node.set_long_running(true);
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;

        let provider: MicrosoftGraphProvider = context.evaluate_pin("provider").await?;
        let event_id: String = context.evaluate_pin("event_id").await?;
        let to_recipients: String = context.evaluate_pin("to_recipients").await?;
        let comment: String = context.evaluate_pin("comment").await.unwrap_or_default();

        let recipients: Vec<Value> = to_recipients
            .split(',')
            .map(|email| email.trim())
            .filter(|email| !email.is_empty())
            .map(|email| json!({ "emailAddress": { "address": email } }))
            .collect();

        let url = provider.api_url(&format!("/me/events/{}/forward", event_id));

        let payload = json!({
            "toRecipients": recipients,
            "comment": comment
        });

        let client = GuardedHttpClient::new(context.execution_environment())?;
        let response = client
            .post(&url)?
            .header("Authorization", format!("Bearer {}", provider.access_token))
            .header("Content-Type", "application/json")
            .json(&payload)
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 202 => {
                context.activate_exec_pin("exec_out").await?;
            }
            Ok(resp) => {
                let error = graph_error_message(resp).await;
                context.set_pin_value("error_message", json!(error)).await?;
                context.activate_exec_pin("error").await?;
            }
            Err(e) => {
                context
                    .set_pin_value("error_message", json!(format!("Request failed: {}", e)))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }
}

#[crate::register_node]
#[derive(Default)]
pub struct ListSharedOutlookMailFoldersNode {}

impl ListSharedOutlookMailFoldersNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for ListSharedOutlookMailFoldersNode {
    fn get_node(&self) -> Node {
        shared_mail_node(
            ListOutlookMailFoldersNode::new().get_node(),
            "data_microsoft_outlook_shared_list_mail_folders",
            "List Shared Mail Folders",
            "listMailFolders",
            "Mail.Read.Shared",
        )
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;
        let address: String = context.evaluate_pin("mailbox").await?;
        let address = match shared_mailbox_address(&address) {
            Ok(address) => address,
            Err(error) => return fail_send(context, &error.to_string()).await,
        };
        ListOutlookMailFoldersNode::new()
            .run_for_mailbox(context, Some(address))
            .await
    }
}

#[crate::register_node]
#[derive(Default)]
pub struct ListSharedOutlookMessagesNode {}

impl ListSharedOutlookMessagesNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for ListSharedOutlookMessagesNode {
    fn get_node(&self) -> Node {
        shared_mail_node(
            ListOutlookMessagesNode::new().get_node(),
            "data_microsoft_outlook_shared_list_messages",
            "List Shared Messages",
            "listMessages",
            "Mail.Read.Shared",
        )
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;
        let address: String = context.evaluate_pin("mailbox").await?;
        let address = match shared_mailbox_address(&address) {
            Ok(address) => address,
            Err(error) => return fail_send(context, &error.to_string()).await,
        };
        ListOutlookMessagesNode::new()
            .run_for_mailbox(context, Some(address))
            .await
    }
}

#[crate::register_node]
#[derive(Default)]
pub struct GetSharedOutlookMessageNode {}

impl GetSharedOutlookMessageNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for GetSharedOutlookMessageNode {
    fn get_node(&self) -> Node {
        shared_mail_node(
            GetOutlookMessageNode::new().get_node(),
            "data_microsoft_outlook_shared_get_message",
            "Get Shared Message",
            "getMessage",
            "Mail.Read.Shared",
        )
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;
        let address: String = context.evaluate_pin("mailbox").await?;
        let address = match shared_mailbox_address(&address) {
            Ok(address) => address,
            Err(error) => return fail_send(context, &error.to_string()).await,
        };
        GetOutlookMessageNode::new()
            .run_for_mailbox(context, Some(address))
            .await
    }
}

#[crate::register_node]
#[derive(Default)]
pub struct GetSharedOutlookMessageAttachmentsNode {}

impl GetSharedOutlookMessageAttachmentsNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for GetSharedOutlookMessageAttachmentsNode {
    fn get_node(&self) -> Node {
        shared_mail_node(
            GetOutlookMessageAttachmentsNode::new().get_node(),
            "data_microsoft_outlook_shared_get_message_attachments",
            "Get Shared Message Attachments",
            "getMessageAttachments",
            "Mail.Read.Shared",
        )
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;
        let address: String = context.evaluate_pin("mailbox").await?;
        let address = match shared_mailbox_address(&address) {
            Ok(address) => address,
            Err(error) => return fail_send(context, &error.to_string()).await,
        };
        GetOutlookMessageAttachmentsNode::new()
            .run_for_mailbox(context, Some(address))
            .await
    }
}

#[crate::register_node]
#[derive(Default)]
pub struct SendSharedOutlookMessageNode {}

impl SendSharedOutlookMessageNode {
    pub fn new() -> Self {
        Self {}
    }
}

#[async_trait]
impl NodeLogic for SendSharedOutlookMessageNode {
    fn get_node(&self) -> Node {
        let mut node = shared_mail_node(
            SendOutlookMessageNode::new().get_node(),
            "data_microsoft_outlook_shared_send_message",
            "Send Shared Message",
            "sendMessage",
            "Mail.Send.Shared",
        );
        node.description = "Send from a shared mailbox using its Sent Items folder. Requires Mail.Send.Shared, Exchange Full Access, and Send As or Send on Behalf permission.".to_owned();
        node.add_input_pin(
            "from_address",
            "From Address",
            "Primary SMTP email address of the shared mailbox. This can differ from its UPN.",
            VariableType::String,
        );
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;
        let address: String = context.evaluate_pin("mailbox").await?;
        let address = match shared_mailbox_address(&address) {
            Ok(address) => address,
            Err(error) => return fail_send(context, &error.to_string()).await,
        };
        let sender: String = context.evaluate_pin("from_address").await?;
        let sender = match shared_mailbox_address(&sender) {
            Ok(sender) => sender,
            Err(error) => return fail_send(context, &error.to_string()).await,
        };
        SendOutlookMessageNode::new()
            .run_for_mailbox(context, Some(address), Some(sender))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::{
        flow::{
            board::ExecutionStage,
            execution::{
                ExecutionEnvironment, internal_node::InternalNode, internal_pin::InternalPin,
            },
        },
        profile::Profile,
        state::{FlowLikeConfig, FlowLikeState},
        utils::http::HTTPClient,
    };
    use flow_like_types::{
        sync::{Mutex, RwLock},
        tokio::{
            self,
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        },
    };
    use std::{
        sync::{Arc, Weak},
        time::Duration,
    };

    async fn mail_context(logic: Arc<dyn NodeLogic>, base_url: &str) -> ExecutionContext {
        let definition = logic.get_node();
        let pins = definition
            .pins
            .iter()
            .map(|(id, pin)| (id.clone(), Arc::new(InternalPin::new(pin, false))))
            .collect();
        let node = Arc::new(InternalNode::new(
            definition,
            pins,
            logic,
            Default::default(),
        ));
        let mut state =
            FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
        state.execution_environment = ExecutionEnvironment::Local;
        let mut context = ExecutionContext::new(
            Arc::new(
                [(node.node_id().to_string(), node.clone())]
                    .into_iter()
                    .collect(),
            ),
            &Weak::new(),
            &Arc::new(state),
            &node,
            &Arc::new(Mutex::new(Default::default())),
            &Arc::new(RwLock::new(Default::default())),
            LogLevel::Info,
            ExecutionStage::Dev,
            Arc::new(Profile::default()),
            None,
            Arc::new(RwLock::new(Vec::new())),
            None,
            None,
            Arc::new(Default::default()),
            None,
        )
        .await;
        context
            .set_pin_value(
                "provider",
                json!(MicrosoftGraphProvider {
                    provider_id: MICROSOFT_PROVIDER_ID.into(),
                    access_token: "synthetic-token".into(),
                    base_url: base_url.into(),
                }),
            )
            .await
            .unwrap();
        context
            .set_pin_value("mailbox", json!("support+team@tenant.invalid"))
            .await
            .unwrap();
        context
    }

    async fn graph_fixture(status: &str, body: Value) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1.0", listener.local_addr().unwrap());
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        let request = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(5), async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0_u8; 2048];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "request ended before its declared body");
                    bytes.extend_from_slice(&buffer[..count]);
                    assert!(
                        bytes.len() <= 64 * 1024,
                        "fixture request exceeded its bound"
                    );
                    if let Some(header_end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
                    {
                        let head = std::str::from_utf8(&bytes[..header_end]).unwrap();
                        let body_length = head
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                            .map(|(_, length)| length.trim().parse::<usize>().unwrap())
                            .unwrap_or(0);
                        if bytes.len() >= header_end + 4 + body_length {
                            break;
                        }
                    }
                }
                socket.write_all(response.as_bytes()).await.unwrap();
                String::from_utf8(bytes).unwrap()
            })
            .await
            .expect("local Graph fixture timed out")
        });
        (base_url, request)
    }

    async fn assert_mail_branch(context: &ExecutionContext, success: bool) {
        for (name, expected) in [("exec_out", success), ("error", !success)] {
            assert_eq!(
                context
                    .get_pin_by_name(name)
                    .await
                    .unwrap()
                    .get_raw_value()
                    .await,
                Some(json!(expected)),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn shared_read_uses_mailbox_route_and_returns_message() {
        let (base_url, request) = graph_fixture(
            "200 OK",
            json!({
                "id": "message/1", "subject": "Synthetic shared message", "isRead": true
            }),
        )
        .await;
        let logic = Arc::new(GetSharedOutlookMessageNode::new());
        let mut context = mail_context(logic.clone(), &base_url).await;
        context
            .set_pin_value("message_id", json!("message/1"))
            .await
            .unwrap();
        context.activate_exec_pin("error").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), logic.run(&mut context))
            .await
            .unwrap()
            .unwrap();
        let request = request.await.unwrap();
        assert!(request.starts_with(
            "GET /v1.0/users/support%2Bteam%40tenant.invalid/messages/message%2F1 HTTP/1.1\r\n"
        ));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer synthetic-token\r\n")
        );
        assert_mail_branch(&context, true).await;
        let message: OutlookMessage = context.evaluate_pin("message").await.unwrap();
        assert_eq!(message.id, "message/1");
        assert_eq!(message.subject.as_deref(), Some("Synthetic shared message"));
        assert!(message.is_read);
    }

    #[tokio::test]
    async fn shared_read_reports_graph_denial_on_error_branch() {
        let (base_url, request) = graph_fixture(
            "403 Forbidden",
            json!({
                "error": {"code": "ErrorAccessDenied", "message": "Synthetic mailbox denial"}
            }),
        )
        .await;
        let logic = Arc::new(GetSharedOutlookMessageNode::new());
        let mut context = mail_context(logic.clone(), &base_url).await;
        context
            .set_pin_value("message_id", json!("message-1"))
            .await
            .unwrap();
        context.activate_exec_pin("exec_out").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), logic.run(&mut context))
            .await
            .unwrap()
            .unwrap();
        let request = request.await.unwrap();
        assert!(request.starts_with(
            "GET /v1.0/users/support%2Bteam%40tenant.invalid/messages/message-1 HTTP/1.1\r\n"
        ));
        assert_mail_branch(&context, false).await;
        let error: String = context.evaluate_pin("error_message").await.unwrap();
        assert!(error.contains("403"));
        assert!(error.contains("ErrorAccessDenied"));
    }

    #[tokio::test]
    async fn shared_send_routes_by_upn_and_sends_from_separate_smtp_address() {
        let (base_url, request) = graph_fixture("202 Accepted", Value::Null).await;
        let logic = Arc::new(SendSharedOutlookMessageNode::new());
        let mut context = mail_context(logic.clone(), &base_url).await;
        for (name, value) in [
            ("from_address", json!("support@example.invalid")),
            ("to", json!("recipient@example.invalid")),
            ("subject", json!("Synthetic local send")),
            (
                "body",
                json!("This request only reaches the local fixture."),
            ),
            ("save_to_sent_items", json!(false)),
        ] {
            context.set_pin_value(name, value).await.unwrap();
        }
        context.activate_exec_pin("error").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), logic.run(&mut context))
            .await
            .unwrap()
            .unwrap();
        let request = request.await.unwrap();
        assert!(
            request.starts_with(
                "POST /v1.0/users/support%2Bteam%40tenant.invalid/sendMail HTTP/1.1\r\n"
            )
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer synthetic-token\r\n")
        );
        let (_, body) = request.split_once("\r\n\r\n").unwrap();
        let body: Value = flow_like_types::json::from_str(body).unwrap();
        assert_eq!(
            body["message"]["from"]["emailAddress"]["address"],
            "support@example.invalid"
        );
        assert_eq!(
            body["message"]["toRecipients"][0]["emailAddress"]["address"],
            "recipient@example.invalid"
        );
        assert_eq!(body["saveToSentItems"], false);
        assert!(body["message"].get("sender").is_none());
        assert_mail_branch(&context, true).await;
    }

    #[test]
    fn shared_mail_nodes_are_registered_with_explicit_mailbox_and_delegated_scopes() {
        let nodes = crate::get_catalog();
        for (suffix, scope) in [
            ("list_mail_folders", "Mail.Read.Shared"),
            ("list_messages", "Mail.Read.Shared"),
            ("get_message", "Mail.Read.Shared"),
            ("get_message_attachments", "Mail.Read.Shared"),
            ("send_message", "Mail.Send.Shared"),
        ] {
            let name = format!("data_microsoft_outlook_shared_{suffix}");
            let matches: Vec<_> = nodes
                .iter()
                .map(|logic| logic.get_node())
                .filter(|node| node.name == name)
                .collect();
            assert_eq!(matches.len(), 1, "{name}");
            let node = &matches[0];
            assert_eq!(
                node.get_required_oauth_scopes(MICROSOFT_PROVIDER_ID),
                [scope]
            );
            let mailbox = node.get_pin_by_name("mailbox").unwrap();
            assert_eq!(mailbox.data_type, VariableType::String);
            assert_eq!(mailbox.default_value, None);
        }
        for (node, scope) in [
            (ListOutlookMailFoldersNode::new().get_node(), "Mail.Read"),
            (ListOutlookMessagesNode::new().get_node(), "Mail.Read"),
            (GetOutlookMessageNode::new().get_node(), "Mail.Read"),
            (
                GetOutlookMessageAttachmentsNode::new().get_node(),
                "Mail.Read",
            ),
            (SendOutlookMessageNode::new().get_node(), "Mail.Send"),
        ] {
            assert_eq!(
                node.get_required_oauth_scopes(MICROSOFT_PROVIDER_ID),
                [scope]
            );
            assert!(node.get_pin_by_name("mailbox").is_none());
        }
    }

    #[test]
    fn mailbox_routes_select_one_user_without_changing_the_graph_origin() {
        let provider = MicrosoftGraphProvider {
            provider_id: MICROSOFT_PROVIDER_ID.into(),
            access_token: "synthetic-token".into(),
            base_url: "https://graph.microsoft.com/v1.0/".into(),
        };
        let address = shared_mailbox_address(" support+reports@example.com ").unwrap();
        for suffix in [
            "/mailFolders",
            "/messages",
            "/messages/id/attachments",
            "/sendMail",
        ] {
            let url =
                reqwest::Url::parse(&outlook_mail_url(&provider, Some(address), suffix)).unwrap();
            assert_eq!(
                url.origin().ascii_serialization(),
                "https://graph.microsoft.com"
            );
            assert_eq!(url.query(), None);
            assert_eq!(url.fragment(), None);
            assert_eq!(
                url.path(),
                format!("/v1.0/users/support%2Breports%40example.com{suffix}")
            );
            assert_eq!(
                outlook_mail_url(&provider, None, suffix),
                format!("https://graph.microsoft.com/v1.0/me{suffix}")
            );
        }
    }

    #[test]
    fn shared_mailbox_rejects_missing_addresses_and_route_injection() {
        for invalid in [
            "",
            " ",
            "me",
            "@example.com",
            "support@",
            "a@b@c",
            "a/b@example.com",
            "a\\b@example.com",
            "a?x@example.com",
            "a#x@example.com",
            "a\nb@example.com",
            "a b@example.com",
        ] {
            assert!(shared_mailbox_address(invalid).is_err(), "{invalid:?}");
        }
        assert!(shared_mailbox_address(&format!("{}@example.com", "a".repeat(320))).is_err());
    }

    #[test]
    fn shared_send_sets_from_and_preserves_recipients_and_sent_items_choice() {
        let original = json!({
            "message": { "subject": "Synthetic test", "toRecipients": email_recipients("recipient@example.com") },
            "saveToSentItems": false,
        });
        let mut personal = original.clone();
        apply_mailbox_sender(&mut personal, None);
        assert_eq!(personal, original);

        let mut shared = original.clone();
        apply_mailbox_sender(&mut shared, Some("support@example.com"));
        assert_eq!(
            shared["message"]["from"],
            json!({ "emailAddress": { "address": "support@example.com" } })
        );
        assert_eq!(
            shared["message"]["toRecipients"],
            original["message"]["toRecipients"]
        );
        assert_eq!(shared["saveToSentItems"], false);
        assert!(shared["message"].get("sender").is_none());
    }

    fn schema_title(node: &Node, pin: &str) -> Value {
        let pin = node.get_pin_by_name(pin).unwrap();
        assert_eq!(pin.value_type, ValueType::Array);
        let schema: Value =
            flow_like_types::json::from_str(pin.schema.as_deref().unwrap()).unwrap();
        schema["title"].clone()
    }

    #[test]
    fn send_message_attaches_files_besides_outlook_attachments() {
        let node = SendOutlookMessageNode::new().get_node();
        assert_eq!(node.version, Some(2));
        assert_eq!(schema_title(&node, "files"), "FlowPath");
        assert_eq!(schema_title(&node, "attachments"), "OutlookAttachment");
        assert_eq!(
            node.get_pin_by_name("files").unwrap().default_value,
            Some(flow_like_types::json::to_vec(&json!([])).unwrap())
        );
    }

    #[test]
    fn recipients_skip_blank_entries() {
        assert_eq!(
            email_recipients(" a@example.com, ,b@example.com,"),
            vec![
                json!({ "emailAddress": { "address": "a@example.com" } }),
                json!({ "emailAddress": { "address": "b@example.com" } }),
            ]
        );
        assert!(email_recipients("").is_empty());
    }

    #[test]
    fn files_follow_outlook_attachments_as_file_attachments() {
        let file = Attachment {
            filename: Some("Q3.pdf".into()),
            content_type: "application/pdf".into(),
            data: b"%PDF".to_vec(),
        };
        let payloads = graph_attachments(Vec::new(), vec![file]);
        assert_eq!(
            payloads,
            vec![json!({
                "@odata.type": "#microsoft.graph.fileAttachment",
                "name": "Q3.pdf",
                "contentType": "application/pdf",
                "contentBytes": "JVBERg==",
            })]
        );
    }
}
