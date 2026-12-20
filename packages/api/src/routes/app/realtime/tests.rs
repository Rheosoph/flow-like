use super::*;
use crate::middleware::jwt::{ExecutorUser, OpenIDUser};
use policy::AppRealtimePolicy;

fn widget() -> Widget {
    Widget {
        package_id: "com.example.demo".into(),
        package_version: "1.0.0".into(),
        widget_id: "table".into(),
        bundle_hash: "a".repeat(64),
    }
}

fn resource() -> Resource {
    serde_json::from_value(json!({
        "name":"orders","kind":"channel","audience":{"type":"personal"},
        "publisherEvents":["on-order"],
        "widgets":[{"packageId":"com.example.demo","packageVersion":"1.0.0","widgetId":"table"}]
    }))
    .unwrap()
}

#[test]
fn independent_namespaces_for_same_user_and_identical_app_forks() {
    let mut r = resource();
    let master = &[4; 32];
    let id = r.scope(master, "a", "rev", "alice");
    assert_eq!(id, r.scope(master, "a", "rev", "alice"));
    assert_eq!(id.len(), 32);
    for other in [
        r.scope(master, "b", "rev", "alice"),
        r.scope(master, "a", "rev", "bob"),
        r.scope(master, "a", "rev2", "alice"),
        r.scope(&[3; 32], "a", "rev", "alice"),
    ] {
        assert_ne!(id, other);
    }
    r.kind = Kind::Room;
    assert_ne!(id, r.scope(master, "a", "rev", "alice"));
    r.audience = Audience::Members;
    assert_eq!(
        r.scope(master, "a", "rev", "alice"),
        r.scope(master, "a", "rev", "bob")
    );
    assert_ne!(
        r.scope(master, "a", "rev", "alice"),
        r.scope(master, "b", "rev", "alice")
    );
    assert_ne!(digest(master, &["a", "ab"]), digest(master, &["aa", "b"]));
}

#[test]
fn binding_requires_exact_package_version_widget_audience_and_right() {
    let mut r = resource();
    let good = widget();
    assert!(r.admit(&good, "alice", "team", false).is_ok());
    assert!(r.admit(&good, "alice", "team", true).is_err());
    r.widgets[0].publish = true;
    assert!(r.admit(&good, "alice", "team", true).is_ok());
    for w in [
        Widget {
            package_id: "com.other".into(),
            ..widget()
        },
        Widget {
            package_version: "2".into(),
            ..widget()
        },
        Widget {
            widget_id: "other".into(),
            ..widget()
        },
    ] {
        assert!(r.admit(&w, "alice", "team", false).is_err());
    }
    r.audience = Audience::Role {
        id: "manager".into(),
    };
    assert!(r.admit(&good, "alice", "team", false).is_err());
    assert!(r.admit(&good, "alice", "manager", true).is_ok());
    r.audience = Audience::Session {
        members: vec!["alice".into()],
    };
    assert!(r.admit(&good, "alice", "team", false).is_ok());
    assert!(r.admit(&good, "bob", "team", false).is_err());
}

#[test]
fn signed_grant_cannot_be_substituted_across_apps_principals_or_operations() {
    backend_jwt::init_for_tests();
    let request = AppSubscription {
        account_id: "alice".into(),
        widget: widget(),
        name: "orders".into(),
        publish: false,
        http: false,
    };
    let mut claims = ChannelClaims::new("one".into(), request, "scope".into());
    let sign = |c: &ChannelClaims| backend_jwt::sign_typed(c, CHANNEL_PROFILE).unwrap();
    let jwt = sign(&claims);
    assert!(ChannelClaims::verify(&jwt, "one", "alice", false).is_ok());
    assert!(ChannelClaims::verify(&jwt, "two", "alice", false).is_err());
    assert!(ChannelClaims::verify(&jwt, "one", "mallory", false).is_err());
    assert!(ChannelClaims::verify(&jwt, "one", "alice", true).is_err());
    assert!(backend_jwt::verify::<Value>(&jwt, TokenType::Realtime).is_err());
    assert!(
        ChannelClaims::verify(&backend_jwt::sign(&claims).unwrap(), "one", "alice", false).is_err()
    );
    claims.typ = TokenType::Realtime;
    assert!(ChannelClaims::verify(&sign(&claims), "one", "alice", false).is_err());
    claims.typ = TokenType::AppChannel;
    claims.exp = 1;
    assert!(ChannelClaims::verify(&sign(&claims), "one", "alice", false).is_err());
}

#[test]
fn callers_cannot_override_routing_or_sender() {
    for key in [
        "appId",
        "sender",
        "topic",
        "target_user_sub",
        "workflow",
        "channel",
    ] {
        let input = json!({"grant":"g","data":false, (key):"spoof"});
        assert!(serde_json::from_value::<AppChannelPublish>(input).is_err());
    }
    assert!(
        serde_json::from_value::<WorkflowPublication>(
            json!({"name":"orders","data":1,"sender":"fake"})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<AppRealtimePolicy>(json!({"resources":[],"originAppId":"a"}))
            .is_err()
    );
}

#[test]
fn only_people_can_request_viewer_grants_and_only_direct_executors_publish_workflows() {
    let alice = AppUser::OpenID(OpenIDUser {
        sub: "alice".into(),
        access_token: "".into(),
    });
    assert_eq!(viewer(&alice).unwrap(), "alice");
    assert!(direct_executor(&alice, "app").is_err());
    let mut executor = ExecutorUser {
        sub: "alice".into(),
        app_id: "app".into(),
        run_id: "run".into(),
        technical_user_id: None,
        app_chain: None,
        correlation: None,
        shadow: false,
        hosted_frontend: false,
        event_id: None,
        custom_bits_owner: None,
        unattended: false,
        bot: None,
    };
    assert!(direct_executor(&AppUser::Executor(executor.clone()), "app").is_err());
    executor.event_id = Some("on-order".into());
    let direct = AppUser::Executor(executor.clone());
    assert!(viewer(&direct).is_err());
    assert!(direct_executor(&direct, "app").is_ok());
    assert!(direct_executor(&direct, "other").is_err());
    let mut channel = resource();
    let event = Some("on-order");
    for (app, run_event, variant) in [
        ("other", event, RunVariant::Primary),
        ("app", Some("on-pay"), RunVariant::Primary),
        ("app", None, RunVariant::Primary),
        ("app", event, RunVariant::Shadow),
        ("app", event, RunVariant::Regression),
    ] {
        assert!(publishing_event(&channel, &executor, app, run_event, variant).is_err());
    }
    for variant in [RunVariant::Primary, RunVariant::Canary] {
        assert_eq!(
            publishing_event(&channel, &executor, "app", event, variant).unwrap(),
            "on-order"
        );
    }
    channel.publisher_events.clear();
    assert!(publishing_event(&channel, &executor, "app", event, RunVariant::Primary).is_err());
    executor.app_chain = Some(vec!["other".into()]);
    assert!(direct_executor(&AppUser::Executor(executor.clone()), "app").is_err());
    executor.app_chain = None;
    executor.shadow = true;
    assert!(direct_executor(&AppUser::Executor(executor), "app").is_err());
}
