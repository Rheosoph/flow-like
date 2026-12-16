use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use flow_like_types::Result;
use serde_json::{Value, json};

use super::*;
use crate::browser::tests::CapEnv;
use crate::{ToolOutcome, run};

#[derive(Default)]
struct Desk {
    trees: Mutex<Vec<UiNode>>,
    actions: Mutex<Vec<ComputerAction>>,
    elements: Mutex<Vec<(String, ElementOp)>>,
    point: Mutex<Option<(i32, i32)>>,
    windows: Mutex<Vec<WindowSummary>>,
    behind: Mutex<Option<UiNode>>,
}

#[async_trait]
impl ComputerBackend for Desk {
    async fn screenshot(&self) -> Result<Screen> {
        Ok(Screen::new(vec![0x89, b'P', b'N', b'G'], 1280, 800))
    }

    async fn act(&self, action: &ComputerAction) -> Result<String> {
        self.actions.lock().unwrap().push(action.clone());
        Ok("done".into())
    }

    async fn windows_listed(&self, _include_offscreen: bool) -> Result<Vec<WindowSummary>> {
        Ok(self.windows.lock().unwrap().clone())
    }

    async fn ui_tree(&self, window: Option<&str>, _depth: usize) -> Result<UiNode> {
        if window.is_some()
            && let Some(tree) = self.behind.lock().unwrap().clone()
        {
            return Ok(tree);
        }
        let mut trees = self.trees.lock().unwrap();
        match trees.len() {
            0 => Err(not_supported("read the controls of a window")),
            1 => Ok(trees[0].clone()),
            _ => Ok(trees.remove(0)),
        }
    }

    async fn act_element(&self, element: &UiNode, op: &ElementOp) -> Result<String> {
        self.elements
            .lock()
            .unwrap()
            .push((element.name.clone(), op.clone()));
        Ok("pressed".into())
    }

    async fn desktop_point(&self, _x: f64, _y: f64) -> Result<Option<(i32, i32)>> {
        Ok(*self.point.lock().unwrap())
    }
}

fn bounds(x: i32, y: i32, width: i32, height: i32) -> Option<UiBounds> {
    Some(UiBounds {
        x,
        y,
        width,
        height,
    })
}

fn control(role: &str, name: &str, at: Option<UiBounds>, children: Vec<UiNode>) -> UiNode {
    UiNode {
        role: role.into(),
        name: name.into(),
        bounds: at,
        children,
        ..UiNode::default()
    }
}

fn with_ids(mut node: UiNode, path: Vec<usize>) -> UiNode {
    node.id =
        Some(json!({ "window_id": "7", "path": path, "role": "x", "name": null }).to_string());
    node.actions = vec!["invoke".into()];
    node.children = node
        .children
        .into_iter()
        .enumerate()
        .map(|(index, child)| {
            let mut next = path.clone();
            next.push(index);
            with_ids(child, next)
        })
        .collect();
    node
}

fn window(buttons: &[(&str, i32)]) -> UiNode {
    let children = buttons
        .iter()
        .map(|(name, x)| control("button", name, bounds(*x, 100, 80, 30), vec![]))
        .collect();
    with_ids(
        control("window", "Mail", bounds(0, 0, 800, 600), children),
        vec![],
    )
}

async fn setup(trees: Vec<UiNode>) -> (Arc<Desk>, CapEnv) {
    let desk = Arc::new(Desk::default());
    *desk.trees.lock().unwrap() = trees;
    let mut env = CapEnv::new().await;
    env.computer = Some(desk.clone());
    (desk, env)
}

async fn call(env: &CapEnv, tool: &str, args: Value) -> ToolOutcome {
    run(tool, args, env).await
}

fn code_of(outcome: &ToolOutcome) -> &'static str {
    assert!(
        !outcome.is_ok(),
        "expected an error, got {:?}",
        outcome.result
    );
    outcome.error.as_ref().expect("error").code
}

fn read_ui() -> Value {
    json!({ "source": "ui" })
}

#[tokio::test]
async fn a_ui_read_numbers_the_controls_and_names_its_table() {
    let (_, env) = setup(vec![window(&[("Attach", 600), ("Save", 700)])]).await;
    let read = call(&env, "computer_read_text", read_ui()).await;
    assert!(read.is_ok(), "{:?}", read.error);
    assert_eq!(read.result["table"], 1);
    assert_eq!(read.result["numbered"], 2);
    let text = read.result["text"].as_str().unwrap();
    assert!(text.contains("[1] button \"Attach\""), "{text}");
    assert!(text.contains("[2] button \"Save\""), "{text}");
}

#[tokio::test]
async fn a_changes_read_keeps_the_numbers_of_the_table_it_extends() {
    let (_, env) = setup(vec![window(&[("Attach", 600), ("Save", 700)])]).await;
    call(&env, "computer_read_text", read_ui()).await;
    let again = call(
        &env,
        "computer_read_text",
        json!({ "source": "ui", "changes": true }),
    )
    .await;
    assert_eq!(again.result["unchanged"], true);
    assert_eq!(again.result["table"], 1);
    let fresh = call(&env, "computer_read_text", read_ui()).await;
    assert_eq!(fresh.result["table"], 2);
}

#[tokio::test]
async fn an_element_is_pressed_through_accessibility_after_it_is_re_read() {
    let tree = window(&[("Attach", 600), ("Save", 700)]);
    let (desk, env) = setup(vec![tree]).await;
    call(&env, "computer_read_text", read_ui()).await;
    let done = call(
        &env,
        "computer_act",
        json!({ "action": "click", "element": 2 }),
    )
    .await;
    assert!(done.is_ok(), "{:?}", done.error);
    assert_eq!(
        *desk.elements.lock().unwrap(),
        [(
            "Save".to_string(),
            ElementOp::Press {
                button: PointerButton::Left,
                count: 1
            }
        )]
    );
    assert!(desk.actions.lock().unwrap().is_empty());
    assert!(done.result.get("app_response_ms").is_some());
}

#[tokio::test]
async fn a_control_that_changed_since_the_read_is_refused_as_stale() {
    let (desk, env) = setup(vec![
        window(&[("Attach", 600), ("Save", 700)]),
        window(&[("Attach", 600), ("Discard", 700)]),
    ])
    .await;
    call(&env, "computer_read_text", read_ui()).await;
    let refused = call(
        &env,
        "computer_act",
        json!({ "action": "click", "element": 2 }),
    )
    .await;
    assert_eq!(code_of(&refused), "stale_target");
    assert!(desk.elements.lock().unwrap().is_empty());

    let (desk, env) = setup(vec![
        window(&[("Attach", 600), ("Save", 700)]),
        window(&[("Attach", 600), ("Save", 760)]),
    ])
    .await;
    call(&env, "computer_read_text", read_ui()).await;
    let moved = call(
        &env,
        "computer_act",
        json!({ "action": "click", "element": 2 }),
    )
    .await;
    assert_eq!(code_of(&moved), "stale_target");
    assert!(desk.elements.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_changed_value_is_not_stale() {
    let mut typed = window(&[("Attach", 600), ("Save", 700)]);
    typed.children[1].value = Some("changed since".into());
    let (desk, env) = setup(vec![window(&[("Attach", 600), ("Save", 700)]), typed]).await;
    call(&env, "computer_read_text", read_ui()).await;
    let done = call(
        &env,
        "computer_act",
        json!({ "action": "click", "element": 2 }),
    )
    .await;
    assert!(done.is_ok(), "{:?}", done.error);
    assert_eq!(desk.elements.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_element_nobody_numbered_is_not_found() {
    let (_, env) = setup(vec![window(&[("Save", 700)])]).await;
    let none = call(
        &env,
        "computer_act",
        json!({ "action": "click", "element": 1 }),
    )
    .await;
    assert_eq!(code_of(&none), "not_found");
    call(&env, "computer_read_text", read_ui()).await;
    let beyond = call(
        &env,
        "computer_act",
        json!({ "action": "click", "element": 9 }),
    )
    .await;
    assert_eq!(code_of(&beyond), "not_found");
    let scroll = call(
        &env,
        "computer_act",
        json!({ "action": "scroll", "element": 1, "text": "down" }),
    )
    .await;
    assert_eq!(code_of(&scroll), "invalid_args");
}

async fn confirmation_of(outcome: &ToolOutcome) -> Value {
    assert_eq!(code_of(outcome), "confirmation_required");
    outcome.error.as_ref().unwrap().details.clone().unwrap()
}

#[tokio::test]
async fn sending_is_refused_until_the_exact_action_is_confirmed() {
    let (desk, env) = setup(vec![window(&[("Attach", 600), ("Send", 700)])]).await;
    call(&env, "computer_read_text", read_ui()).await;
    let args = json!({ "action": "click", "element": 2 });
    let refused = call(&env, "computer_act", args.clone()).await;
    let details = confirmation_of(&refused).await;
    assert_eq!(details["reason"], "send");
    assert!(desk.elements.lock().unwrap().is_empty());

    let mut confirmed = args.clone();
    confirmed["confirm"] = details["confirm"].clone();
    confirmed["confirm_what"] = details["confirm_what"].clone();
    let done = call(&env, "computer_act", confirmed.clone()).await;
    assert!(done.is_ok(), "{:?}", done.error);
    assert_eq!(desk.elements.lock().unwrap().len(), 1);

    let mut other_action = confirmed.clone();
    other_action["action"] = json!("double_click");
    let replay = call(&env, "computer_act", other_action).await;
    assert_eq!(code_of(&replay), "confirmation_required");
    assert_eq!(desk.elements.lock().unwrap().len(), 1);

    let mut forged = confirmed;
    forged["confirm"] = json!("0".repeat(32));
    assert_eq!(
        code_of(&call(&env, "computer_act", forged).await),
        "confirmation_required"
    );
}

#[tokio::test]
async fn a_confirmation_for_one_control_does_not_cover_another() {
    let tree = window(&[("Send", 600), ("Löschen", 700)]);
    let (desk, env) = setup(vec![tree]).await;
    call(&env, "computer_read_text", read_ui()).await;
    let first = call(
        &env,
        "computer_act",
        json!({ "action": "click", "element": 1 }),
    )
    .await;
    let details = confirmation_of(&first).await;
    let replay = call(
        &env,
        "computer_act",
        json!({
            "action": "click",
            "element": 2,
            "confirm": details["confirm"],
            "confirm_what": details["confirm_what"],
        }),
    )
    .await;
    let second = confirmation_of(&replay).await;
    assert_eq!(second["reason"], "delete");
    assert_ne!(second["confirm"], details["confirm"]);
    assert!(desk.elements.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_pixel_click_on_a_delete_button_is_refused() {
    let (desk, env) = setup(vec![window(&[("Cancel", 600), ("Delete", 700)])]).await;
    *desk.point.lock().unwrap() = Some((720, 110));
    let refused = call(
        &env,
        "computer_act",
        json!({ "action": "click", "x": 50, "y": 40 }),
    )
    .await;
    assert_eq!(confirmation_of(&refused).await["reason"], "delete");
    assert!(desk.actions.lock().unwrap().is_empty());

    *desk.point.lock().unwrap() = Some((620, 110));
    let fine = call(
        &env,
        "computer_act",
        json!({ "action": "click", "x": 50, "y": 40 }),
    )
    .await;
    assert!(fine.is_ok(), "{:?}", fine.error);
    assert_eq!(desk.actions.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_pixel_click_runs_when_the_computer_cannot_say_what_is_there() {
    let (desk, env) = setup(vec![window(&[("Delete", 700)])]).await;
    let done = call(
        &env,
        "computer_act",
        json!({ "action": "click", "x": 710, "y": 110 }),
    )
    .await;
    assert!(done.is_ok(), "{:?}", done.error);
    assert_eq!(desk.actions.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn typing_into_a_secure_field_or_a_stored_secret_needs_confirmation() {
    let mut tree = window(&[("Save", 700)]);
    tree.children[0] = {
        let mut field = control("text_field", "Name", bounds(10, 10, 200, 24), vec![]);
        field.secure = true;
        field.states = vec!["focused".into()];
        with_ids(field, vec![0])
    };
    let (desk, env) = setup(vec![tree]).await;
    let refused = call(
        &env,
        "computer_act",
        json!({ "action": "type", "text": "hunter2" }),
    )
    .await;
    assert_eq!(confirmation_of(&refused).await["reason"], "credentials");
    assert!(desk.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pressing_enter_in_a_message_field_asks_and_other_keys_do_not() {
    let mut tree = window(&[("Save", 700)]);
    tree.children[0] = {
        let mut field = control("text_field", "Message", bounds(10, 10, 200, 24), vec![]);
        field.states = vec!["focused".into()];
        with_ids(field, vec![0])
    };
    let (desk, env) = setup(vec![tree]).await;
    let refused = call(
        &env,
        "computer_act",
        json!({ "action": "key", "text": "Enter" }),
    )
    .await;
    assert_eq!(confirmation_of(&refused).await["reason"], "send");
    let tab = call(
        &env,
        "computer_act",
        json!({ "action": "key", "text": "Tab" }),
    )
    .await;
    assert!(tab.is_ok(), "{:?}", tab.error);
    assert_eq!(desk.actions.lock().unwrap().len(), 1);
}

fn listed(id: &str, focused: bool, x: i32, width: u32) -> WindowSummary {
    WindowSummary {
        id: id.into(),
        title: id.into(),
        app: None,
        x,
        y: 0,
        width,
        height: 600,
        focused,
        minimized: false,
        onscreen: true,
    }
}

#[tokio::test]
async fn a_pixel_click_is_classified_from_the_window_that_holds_the_point() {
    let (desk, env) = setup(vec![window(&[("Cancel", 700)])]).await;
    *desk.point.lock().unwrap() = Some((720, 110));
    *desk.windows.lock().unwrap() = vec![listed("9", false, 600, 600), listed("7", true, 0, 600)];
    *desk.behind.lock().unwrap() = Some(window(&[("Delete", 700)]));
    let refused = call(
        &env,
        "computer_act",
        json!({ "action": "click", "x": 50, "y": 40 }),
    )
    .await;
    assert_eq!(confirmation_of(&refused).await["reason"], "delete");
    assert!(desk.actions.lock().unwrap().is_empty());

    *desk.windows.lock().unwrap() = vec![listed("7", true, 0, 800), listed("9", false, 600, 600)];
    let front = call(
        &env,
        "computer_act",
        json!({ "action": "click", "x": 50, "y": 40 }),
    )
    .await;
    assert!(front.is_ok(), "{:?}", front.error);
}

fn field_window(role: &str, name: &str, secure: bool) -> UiNode {
    let mut field = control(role, name, bounds(10, 10, 200, 24), vec![]);
    field.states = vec!["focused".into()];
    field.secure = secure;
    let mut tree = window(&[]);
    tree.children = vec![with_ids(field, vec![0])];
    tree
}

async fn type_secret(tree: UiNode) -> ToolOutcome {
    let (_, env) = setup(vec![tree]).await;
    env.inner
        .secrets
        .lock()
        .unwrap()
        .insert("NOTE".into(), "s3cr3t-value".into());
    call(
        &env,
        "computer_act",
        json!({ "action": "type", "text": "{{secret:NOTE}}" }),
    )
    .await
}

#[tokio::test]
async fn a_stored_secret_typed_into_a_readable_field_asks() {
    let refused = type_secret(field_window("text_field", "Notes", false)).await;
    assert_eq!(confirmation_of(&refused).await["reason"], "credentials");
}

#[tokio::test]
async fn a_stored_secret_typed_into_a_secure_field_runs() {
    let typed = type_secret(field_window("text_field", "Notes", true)).await;
    assert!(typed.is_ok(), "{:?}", typed.error);
}
