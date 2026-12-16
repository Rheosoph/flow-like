use flow_like::flow::{
    board::Board,
    execution::{ExecutionEnvironment, ExecutorApiAuth, context::ExecutionContext},
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_catalog_data_support::remote_util::{
    control_plane_http_client, error_for_status, log_shadow_refusal, refuse_in_shadow,
};
use flow_like_types::{Value, anyhow, async_trait, json::json, reqwest::Url};

const USER_PIN: &str = "_flow_user_sub";

#[crate::register_node]
#[derive(Default)]
pub struct PublishRealtimeMessageNode;

#[async_trait]
impl NodeLogic for PublishRealtimeMessageNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "publish_realtime_message",
            "Publish Realtime Message",
            "Send a JSON value from a live server Event to subscribers of an app channel. The channel must allow this Event to publish.",
            "Realtime",
        );
        node.set_flowscript_name("realtime", "publish");
        node.add_icon("/flow/icons/message.svg");
        node.add_input_pin(
            "exec_in",
            "Input",
            "Publish a message",
            VariableType::Execution,
        );
        node.add_input_pin(
            "name",
            "Channel",
            "Name of a channel that allows workflow messages in this app",
            VariableType::String,
        );
        node.add_input_pin(
            "data",
            "Data",
            "JSON value to send, up to 16 KiB when encoded",
            VariableType::Generic,
        )
        .set_default_value(Some(json!({})));
        node.add_input_pin(
            USER_PIN,
            "User",
            "For personal channels, choose an app member. Interactive runs default to the member who started the run. Unattended runs require a member. Leave empty for shared channels.",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));
        node.add_output_pin(
            "exec_out",
            "Output",
            "Continue when the server accepts the message. Subscribers may receive it later.",
            VariableType::Execution,
        );
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        if let Err(refusal) = refuse_in_shadow(context, "publish realtime messages") {
            return Err(log_shadow_refusal(context, refusal));
        }
        if context.execution_environment() != ExecutionEnvironment::Server {
            return Err(anyhow!("Publish Realtime Message requires a server run"));
        }
        let name = context.evaluate_pin::<String>("name").await?;
        let data = context.evaluate_pin::<Value>("data").await?;
        let target = context.evaluate_pin::<String>(USER_PIN).await?;
        let body = publish_body(&name, data, &target)?;
        let app_id = context
            .execution_cache
            .as_ref()
            .map(|cache| cache.app_id.as_str())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| anyhow!("This run has no app ID"))?;
        let (url, token) = publish_endpoint(
            context.executor_api_auth.as_ref(),
            context.profile.secure,
            app_id,
        )?;
        let response = control_plane_http_client()
            .post(url)
            .bearer_auth(token)
            .json(&body)
            .send()
            .await?;
        error_for_status(response, "Publishing a realtime message").await?;
        context.activate_exec_pin("exec_out").await?;
        Ok(())
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        let _ = node.match_type("data", board, None, None);
    }
}

fn publish_endpoint<'a>(
    auth: Option<&'a ExecutorApiAuth>,
    secure: bool,
    app_id: &str,
) -> flow_like_types::Result<(Url, &'a str)> {
    let auth = auth
        .filter(|auth| !auth.token().trim().is_empty())
        .ok_or_else(|| anyhow!("Publish Realtime Message requires an authenticated executor"))?;
    let url = flow_like::hub::hub_api_url(
        auth.api_url(),
        secure,
        &["execution", "apps", app_id, "realtime", "publish"],
    )?;
    Ok((url, auth.token()))
}

fn publish_body(name: &str, data: Value, target: &str) -> flow_like_types::Result<Value> {
    if name.trim().is_empty() {
        return Err(anyhow!("Choose a realtime channel"));
    }
    if flow_like_types::json::to_vec(&data)?.len() > 16 * 1024 {
        return Err(anyhow!("Realtime message data exceeds 16 KiB"));
    }
    let mut body = json!({"name": name.trim(), "data": data});
    if !target.trim().is_empty() {
        body["target_user_sub"] = json!(target.trim());
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_requires_executor_auth_and_uses_its_app_callback() {
        assert!(publish_endpoint(None, true, "app-1").is_err());
        let auth = ExecutorApiAuth::new("signed".into(), "http://callback:8080/api/v1".into());
        let (url, token) = publish_endpoint(Some(&auth), true, "app-1").unwrap();
        assert_eq!(
            url.as_str(),
            "http://callback:8080/api/v1/execution/apps/app-1/realtime/publish"
        );
        assert_eq!(token, "signed");
    }

    #[test]
    fn only_a_selected_member_adds_a_target() {
        let data = json!({"sender": "untrusted", "items": [1, 2]});
        assert_eq!(
            publish_body("orders", data.clone(), " ").unwrap(),
            json!({"name": "orders", "data": data}),
        );
        assert_eq!(
            publish_body("orders", json!(1), " member ").unwrap(),
            json!({"name": "orders", "data": 1, "target_user_sub": "member"}),
        );
    }

    #[test]
    fn rejects_empty_names_and_limits_encoded_bytes() {
        assert!(publish_body(" ", json!(1), "").is_err());
        assert!(publish_body("orders", json!("a".repeat(16 * 1024 - 2)), "").is_ok());
        assert!(publish_body("orders", json!("é".repeat(8 * 1024)), "").is_err());
    }
}
