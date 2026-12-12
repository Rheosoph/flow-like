use super::{
    AppTarget, Ctx, Effect, Tool, app_operation_object, confirm, limit, operation,
    operation_object, optional_string, required, segment, signed_in_session, string, tool,
    unknown_operation, with_query,
};
use reqwest::Method;
use serde_json::{Map, Value, json};

const ROLE_PERMISSIONS: &[(&str, i64)] = &[
    ("Owner", 1 << 0),
    ("Admin", 1 << 1),
    ("ReadTeam", 1 << 2),
    ("ReadRoles", 1 << 3),
    ("ReadFiles", 1 << 4),
    ("WriteFiles", 1 << 5),
    ("InvokeApi", 1 << 6),
    ("WriteMeta", 1 << 7),
    ("ReadBoards", 1 << 8),
    ("ExecuteBoards", 1 << 9),
    ("WriteBoards", 1 << 10),
    ("ListEvents", 1 << 11),
    ("ReadEvents", 1 << 12),
    ("ExecuteEvents", 1 << 13),
    ("WriteEvents", 1 << 14),
    ("ReadLogs", 1 << 15),
    ("ReadAnalytics", 1 << 16),
    ("ReadConfig", 1 << 17),
    ("WriteConfig", 1 << 18),
    ("ReadTemplates", 1 << 19),
    ("WriteTemplates", 1 << 20),
    ("ReadCourses", 1 << 21),
    ("WriteCourses", 1 << 22),
    ("ReadWidgets", 1 << 23),
    ("WriteWidgets", 1 << 24),
    ("WriteRoutes", 1 << 25),
    ("ReadDatabase", 1 << 26),
    ("WriteDatabase", 1 << 27),
];

/// `list_links` is left out on purpose: it returns the links' join tokens.
const TEAM_READS: &[&str] = &[
    "list_members",
    "find_user",
    "list_invites",
    "list_join_requests",
];
const OWNER_BIT: i64 = 1;
const ROLE_READS: &[&str] = &["permissions", "list", "me"];
const SUITE_READS: &[&str] = &["list", "get", "list_requests", "publication"];
const INVITATION_READS: &[&str] = &["my_invites"];

pub(super) fn permission_bits(value: &Value) -> Result<i64, String> {
    let all = ROLE_PERMISSIONS.iter().fold(0, |bits, (_, bit)| bits | bit);
    match value {
        Value::Number(number) => {
            let bits = number
                .as_i64()
                .ok_or_else(|| format!("permissions {number} is not an integer bit set."))?;
            if bits < 0 || bits & !all != 0 {
                return Err(format!(
                    "permissions {bits} has bits that are not role permissions."
                ));
            }
            Ok(bits)
        }
        Value::String(name) => permission_bits(&json!([name])),
        Value::Array(names) => names.iter().try_fold(0, |bits, name| {
            let name = name
                .as_str()
                .ok_or_else(|| "permissions must be a list of permission names.".to_owned())?;
            ROLE_PERMISSIONS
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(name.trim()))
                .map(|(_, bit)| bits | bit)
                .ok_or_else(|| {
                    format!("Unknown permission '{name}'. Use the 'permissions' operation to list the names.")
                })
        }),
        _ => Err("permissions must be a number or a list of permission names.".into()),
    }
}

fn permission_names(bits: i64) -> Vec<&'static str> {
    ROLE_PERMISSIONS
        .iter()
        .filter(|(_, bit)| bits & bit != 0)
        .map(|(name, _)| *name)
        .collect()
}

fn with_permission_names(role: &mut Value) {
    if let Some(bits) = role.get("permissions").and_then(Value::as_i64) {
        role["permission_names"] = json!(permission_names(bits));
    }
}

/// Suites speak SCREAMING_SNAKE on the wire.
pub(super) fn wire_visibility(value: &str) -> Result<&'static str, String> {
    match value
        .trim()
        .to_lowercase()
        .replace(['_', '-', ' '], "")
        .as_str()
    {
        "private" => Ok("PRIVATE"),
        "prototype" => Ok("PROTOTYPE"),
        "public" => Ok("PUBLIC"),
        "publicrequestaccess" => Ok("PUBLIC_REQUEST_ACCESS"),
        other => Err(format!(
            "Unknown visibility '{other}'. Use Private, Prototype, Public or PublicRequestAccess."
        )),
    }
}

fn online(target: &AppTarget, what: &str) -> Result<(), String> {
    if target.local {
        return Err(format!(
            "{what} exists only for online apps; this app is offline (local-only)."
        ));
    }
    Ok(())
}

fn paged(path: &str, args: &Value) -> String {
    with_query(
        path,
        &[
            (
                "offset",
                Some(limit(args, "offset", "offset", 0, 100_000).to_string()),
            ),
            (
                "limit",
                Some(limit(args, "limit", "limit", 50, 200).to_string()),
            ),
        ],
    )
}

fn pick(args: &Value, fields: &[&str]) -> Value {
    let mut body = Map::new();
    for field in fields {
        if let Some(value) = args.get(*field).filter(|value| !value.is_null()) {
            body.insert((*field).into(), value.clone());
        }
    }
    Value::Object(body)
}

async fn team(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?.to_owned();
    let target = AppTarget::resolve(&ctx, &args).await?;
    online(&target, "Team management")?;
    match operation.as_str() {
        "list_members" => target.hub(Method::GET, &paged("/team", &args), None).await,
        "find_user" => {
            let query = required(&args, "query", "query")?;
            let path = with_query(
                &format!("user/search/{}", segment(&query)),
                &[
                    ("limit", Some("25".into())),
                    ("app_id", Some(target.app_id.clone())),
                ],
            );
            target.session.request(Method::GET, &path, None).await
        }
        "invite" => {
            let sub = required(&args, "sub", "sub")?;
            let body = json!({"sub": sub, "message": optional_string(&args, "message").unwrap_or_default()});
            target.hub(Method::PUT, "/team/invite", Some(&body)).await?;
            Ok(json!({"status": "ok", "invited": sub}))
        }
        "list_invites" => {
            target
                .hub(Method::GET, &paged("/team/invites", &args), None)
                .await
        }
        "revoke_invite" => {
            let id = required(&args, "invite_id", "inviteId")?;
            target
                .hub(
                    Method::DELETE,
                    &format!("/team/invites/{}", segment(&id)),
                    None,
                )
                .await?;
            Ok(json!({"status": "ok", "revoked": id}))
        }
        "create_link" => {
            let body = json!({
                "name": optional_string(&args, "name").unwrap_or_default(),
                "max_uses": args.get("max_uses").cloned().unwrap_or(Value::Null),
                "expires_in_hours": args.get("expires_in_hours").cloned().unwrap_or(Value::Null),
            });
            target.hub(Method::PUT, "/team/link", Some(&body)).await?;
            Ok(
                json!({"status": "ok", "next": "The hub returns no token here; call list_links for the new link's token."}),
            )
        }
        "list_links" => target.hub(Method::GET, "/team/link", None).await,
        "delete_link" => {
            let id = required(&args, "link_id", "linkId")?;
            target
                .hub(
                    Method::DELETE,
                    &format!("/team/link/{}", segment(&id)),
                    None,
                )
                .await?;
            Ok(json!({"status": "ok", "deleted": id}))
        }
        "list_join_requests" => {
            target
                .hub(Method::GET, &paged("/team/queue", &args), None)
                .await
        }
        "accept_join_request" | "reject_join_request" => {
            let id = required(&args, "request_id", "requestId")?;
            let method = if operation == "accept_join_request" {
                Method::POST
            } else {
                Method::DELETE
            };
            target
                .hub(method, &format!("/team/queue/{}", segment(&id)), None)
                .await?;
            Ok(json!({"status": "ok", "request_id": id, "operation": operation}))
        }
        "remove_member" => {
            let sub = required(&args, "sub", "sub")?;
            confirm(&args, &sub, "member sub")?;
            target
                .hub(Method::DELETE, &format!("/team/{}", segment(&sub)), None)
                .await?;
            Ok(json!({"status": "ok", "removed": sub}))
        }
        "leave" => {
            confirm(&args, &target.app_id, "app id")?;
            let sub = target
                .session
                .subject
                .clone()
                .ok_or("Leaving needs a signed-in Flow-Like account on the current profile.")?;
            target
                .hub(Method::DELETE, &format!("/team/{}", segment(&sub)), None)
                .await?;
            if let Err(error) =
                crate::functions::app::delete_app(target.app(), target.app_id.clone()).await
            {
                tracing::debug!(
                    "Local MCP: left app {}, local copy not removed: {error}",
                    target.app_id
                );
            }
            Ok(json!({"status": "ok", "left_app_id": target.app_id}))
        }
        other => Err(unknown_operation("team", other)),
    }
}

async fn invitations(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?.to_owned();
    let session = signed_in_session(&ctx).await?;
    let app =
        |key: &str| -> Result<String, String> { required(&args, key, key).map(|id| segment(&id)) };
    match operation.as_str() {
        "my_invites" => session.request(Method::GET, "user/invites", None).await,
        "accept_invite" | "decline_invite" => {
            let id = required(&args, "invite_id", "inviteId")?;
            let method = if operation == "accept_invite" {
                Method::POST
            } else {
                Method::DELETE
            };
            session
                .request(method, &format!("user/invites/{}", segment(&id)), None)
                .await?;
            Ok(json!({"status": "ok", "invite_id": id, "operation": operation}))
        }
        "join_via_link" => {
            let token = required(&args, "token", "token")?;
            let path = format!(
                "apps/{}/team/link/join/{}",
                app("target_app_id")?,
                segment(&token)
            );
            session.request(Method::POST, &path, None).await
        }
        "request_to_join" => {
            let body = json!({"comment": optional_string(&args, "comment").unwrap_or_default()});
            let path = format!("apps/{}/team/queue", app("target_app_id")?);
            session.request(Method::PUT, &path, Some(&body)).await?;
            Ok(json!({"status": "ok", "requested": args["target_app_id"]}))
        }
        other => Err(unknown_operation("my_invitations", other)),
    }
}

async fn roles(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?.to_owned();
    if operation == "permissions" {
        let list = ROLE_PERMISSIONS
            .iter()
            .map(|(name, bit)| json!({"name": name, "bit": bit}))
            .collect::<Vec<_>>();
        return Ok(json!({"permissions": list}));
    }
    let target = AppTarget::resolve(&ctx, &args).await?;
    if target.local {
        return if operation == "me" {
            Ok(json!({
                "role_name": "Owner",
                "is_owner": true,
                "can_leave": false,
                "permissions": 1,
                "permission_names": ["Owner"],
            }))
        } else {
            Err("Roles exist only for online apps; this app is offline (local-only) and has a single owner.".into())
        };
    }
    match operation.as_str() {
        "list" => {
            let mut value = target.hub(Method::GET, "/roles", None).await?;
            if let Some(roles) = value.get_mut(1).and_then(Value::as_array_mut) {
                roles.iter_mut().for_each(with_permission_names);
            }
            Ok(json!({"default_role_id": value.get(0), "roles": value.get(1)}))
        }
        "me" => {
            let mut role = target.hub(Method::GET, "/roles/me", None).await?;
            with_permission_names(&mut role);
            Ok(role)
        }
        "upsert" => upsert_role(&target, &args).await,
        "delete" => {
            let id = required(&args, "role_id", "roleId")?;
            confirm(&args, &id, "role id")?;
            target
                .hub(Method::DELETE, &format!("/roles/{}", segment(&id)), None)
                .await?;
            Ok(json!({"status": "ok", "deleted": id}))
        }
        "set_default" => {
            let id = required(&args, "role_id", "roleId")?;
            target
                .hub(
                    Method::PUT,
                    &format!("/roles/{}/default", segment(&id)),
                    None,
                )
                .await?;
            Ok(json!({"status": "ok", "default_role_id": id}))
        }
        "assign" => {
            let id = required(&args, "role_id", "roleId")?;
            let sub = required(&args, "sub", "sub")?;
            let roles = target.hub(Method::GET, "/roles", None).await?;
            let owner_role = roles
                .get(1)
                .and_then(Value::as_array)
                .and_then(|roles| {
                    roles
                        .iter()
                        .find(|role| role.get("id").and_then(Value::as_str) == Some(id.as_str()))
                })
                .and_then(|role| role.get("permissions").and_then(Value::as_i64))
                .is_some_and(|bits| bits & OWNER_BIT != 0);
            if owner_role {
                confirm(
                    &args,
                    &sub,
                    "new owner's sub (assigning the Owner role transfers ownership of the app)",
                )?;
            }
            target
                .hub(
                    Method::POST,
                    &format!("/roles/{}/assign/{}", segment(&id), segment(&sub)),
                    None,
                )
                .await?;
            Ok(json!({"status": "ok", "role_id": id, "sub": sub}))
        }
        other => Err(unknown_operation("roles", other)),
    }
}

async fn upsert_role(target: &AppTarget, args: &Value) -> Result<Value, String> {
    let now = chrono::Utc::now().to_rfc3339();
    let permissions = args.get("permissions").map(permission_bits).transpose()?;
    if permissions.is_some_and(|bits| bits & OWNER_BIT != 0) {
        return Err("A role cannot grant Owner. To hand the app over, assign the existing Owner role with roles assign.".into());
    }
    let existing = match string(args, "role_id", "roleId") {
        Some(id) => {
            let listed = target.hub(Method::GET, "/roles", None).await?;
            let role = listed
                .get(1)
                .and_then(Value::as_array)
                .and_then(|roles| roles.iter().find(|role| role["id"] == id))
                .cloned()
                .ok_or_else(|| format!("Role '{id}' does not exist on this app."))?;
            Some(role)
        }
        None => None,
    };
    let mut role = match existing {
        Some(Value::Object(role)) => role,
        _ => {
            let name = required(args, "name", "name")?;
            let permissions = permissions
                .ok_or("Creating a role requires permissions (names or a bit number).")?;
            let mut role = Map::new();
            role.insert("id".into(), json!(flow_like_types::create_id()));
            role.insert("app_id".into(), json!(target.app_id));
            role.insert("name".into(), json!(name));
            role.insert("description".into(), json!(""));
            role.insert("permissions".into(), json!(permissions));
            role.insert("created_at".into(), json!(now));
            role
        }
    };
    for field in ["name", "description", "attributes"] {
        if let Some(value) = args.get(field).filter(|value| !value.is_null()) {
            role.insert(field.into(), value.clone());
        }
    }
    if let Some(permissions) = permissions {
        role.insert("permissions".into(), json!(permissions));
    }
    role.insert("updated_at".into(), json!(now));
    let id = role["id"].as_str().unwrap_or_default().to_owned();
    let body = Value::Object(role);
    target
        .hub(
            Method::PUT,
            &format!("/roles/{}", segment(&id)),
            Some(&body),
        )
        .await?;
    Ok(
        json!({"status": "ok", "role_id": id, "note": "Pass role_id to update this role; a role created here is stored under a server-assigned id, so list roles to read it."}),
    )
}

fn suite_path(args: &Value) -> Result<String, String> {
    Ok(format!(
        "/groups/{}",
        segment(&required(args, "suite_id", "suiteId")?)
    ))
}

async fn suites(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?.to_owned();
    let target = AppTarget::resolve(&ctx, &args).await?;
    online(&target, "Suites")?;
    match operation.as_str() {
        "list" => target.hub(Method::GET, "/groups", None).await,
        "get" => target.hub(Method::GET, &suite_path(&args)?, None).await,
        "create" => {
            required(&args, "name", "name")?;
            let body = pick(
                &args,
                &["name", "description", "use_case", "tags", "member_app_ids"],
            );
            target.hub(Method::POST, "/groups", Some(&body)).await
        }
        "update" => {
            let body = pick(
                &args,
                &["name", "description", "use_case", "tags", "status"],
            );
            target
                .hub(Method::PUT, &suite_path(&args)?, Some(&body))
                .await
        }
        "delete" => {
            let id = required(&args, "suite_id", "suiteId")?;
            confirm(&args, &id, "suite id")?;
            target
                .hub(Method::DELETE, &suite_path(&args)?, None)
                .await?;
            Ok(json!({"status": "ok", "deleted": id}))
        }
        "add_app" => {
            let member = required(&args, "member_app_id", "memberAppId")?;
            let body = json!({"member_app_id": member});
            target
                .hub(
                    Method::POST,
                    &format!("{}/members", suite_path(&args)?),
                    Some(&body),
                )
                .await
        }
        "remove_app" => {
            let member = required(&args, "member_app_id", "memberAppId")?;
            let path = format!("{}/members/{}", suite_path(&args)?, segment(&member));
            target.hub(Method::DELETE, &path, None).await?;
            Ok(json!({"status": "ok", "removed": member}))
        }
        "leave" => {
            let path = format!("{}/membership", suite_path(&args)?);
            target.hub(Method::DELETE, &path, None).await?;
            Ok(json!({"status": "ok", "left_app_id": target.app_id}))
        }
        "list_requests" => target.hub(Method::GET, "/groups/requests", None).await,
        "accept_request" | "decline_request" => {
            let id = required(&args, "member_id", "memberId")?;
            let method = if operation == "accept_request" {
                Method::POST
            } else {
                Method::DELETE
            };
            target
                .hub(method, &format!("/groups/requests/{}", segment(&id)), None)
                .await?;
            Ok(json!({"status": "ok", "member_id": id, "operation": operation}))
        }
        "set_visibility" => {
            let visibility = wire_visibility(&required(&args, "visibility", "visibility")?)?;
            let body = json!({
                "visibility": visibility,
                "message": optional_string(&args, "message"),
            });
            target
                .hub(
                    Method::PATCH,
                    &format!("{}/visibility", suite_path(&args)?),
                    Some(&body),
                )
                .await
        }
        "publication" => {
            target
                .hub(
                    Method::GET,
                    &format!("{}/publication", suite_path(&args)?),
                    None,
                )
                .await
        }
        other => Err(unknown_operation("suites", other)),
    }
}

pub(super) fn tools() -> Vec<Tool> {
    let team_ops = [
        "list_members",
        "find_user",
        "invite",
        "list_invites",
        "revoke_invite",
        "create_link",
        "list_links",
        "delete_link",
        "list_join_requests",
        "accept_join_request",
        "reject_join_request",
        "remove_member",
        "leave",
    ];
    let role_ops = [
        "permissions",
        "list",
        "me",
        "upsert",
        "delete",
        "set_default",
        "assign",
    ];
    let suite_ops = [
        "list",
        "get",
        "create",
        "update",
        "delete",
        "add_app",
        "remove_app",
        "leave",
        "list_requests",
        "accept_request",
        "decline_request",
        "set_visibility",
        "publication",
    ];
    let invitation_ops = [
        "my_invites",
        "accept_invite",
        "decline_invite",
        "join_via_link",
        "request_to_join",
    ];
    vec![
        tool(
            "team",
            Effect::ReadOps(TEAM_READS),
            "Manage the team of an ONLINE app (offline apps have no team). Operations: list_members {offset?, limit?}; find_user {query: name, handle, email or user id} resolves a person to the `sub` that invite needs (needs Admin on the app); invite {sub, message?}; list_invites {offset?, limit?}; revoke_invite {invite_id}; create_link {name?, max_uses?, expires_in_hours?} makes a shareable join link; list_links (includes each link's join token, so it needs a full-access token); delete_link {link_id}; list_join_requests {offset?, limit?}; accept_join_request {request_id}; reject_join_request {request_id}; remove_member {sub, confirm: the same sub}; leave {confirm: this app_id} removes you from the team and the local copy. Roles are set with the `roles` tool. Invitations addressed to you are handled by `my_invitations`.",
            app_operation_object(
                &team_ops,
                json!({
                    "query": {"type": "string", "description": "find_user: name, handle, email or user id."},
                    "sub": {"type": "string", "description": "User sub (id) from find_user or list_members."},
                    "message": {"type": "string"},
                    "invite_id": {"type": "string"},
                    "link_id": {"type": "string"},
                    "request_id": {"type": "string"},
                    "name": {"type": "string", "description": "create_link: label of the link."},
                    "max_uses": {"type": "integer"},
                    "expires_in_hours": {"type": "integer", "description": "Omit for a link that never expires."},
                    "offset": {"type": "integer"},
                    "limit": {"type": "integer"},
                    "confirm": {"type": "string", "description": "remove_member: the sub; leave: the app id."},
                }),
            ),
            team,
        ),
        tool(
            "my_invitations",
            Effect::ReadOps(INVITATION_READS),
            "Your own team invitations and join requests, across apps. Operations: my_invites (invitations sent to you); accept_invite {invite_id}; decline_invite {invite_id}; join_via_link {target_app_id, token}; request_to_join {target_app_id, comment?} asks the owners of an app to let you in.",
            operation_object(
                &invitation_ops,
                json!({
                    "invite_id": {"type": "string"},
                    "target_app_id": {"type": "string", "description": "App to join."},
                    "token": {"type": "string", "description": "Token of an invite link."},
                    "comment": {"type": "string"},
                }),
            ),
            invitations,
        ),
        tool(
            "roles",
            Effect::ReadOps(ROLE_READS),
            "Roles and permissions of an ONLINE app. Operations: permissions (every permission name with its bit; works for any app_id); list (default role id + roles with permission_names); me (your own role); upsert {role_id? (omit to create), name, description?, permissions: a list of names such as [\"ReadBoards\",\"ExecuteBoards\"] or a bit number, attributes?} (Owner can never be granted); delete {role_id, confirm: the role id}; set_default {role_id} (role new members get); assign {role_id, sub} (put a team member into a role; assigning the Owner role transfers the app and needs confirm: the sub). Offline apps only support `me` (always Owner).",
            app_operation_object(
                &role_ops,
                json!({
                    "role_id": {"type": "string"},
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "permissions": {"description": "Permission names (array of strings) or a bit-set number.", "oneOf": [{"type": "array", "items": {"type": "string"}}, {"type": "integer"}]},
                    "attributes": {"type": "array", "items": {"type": "string"}},
                    "sub": {"type": "string"},
                    "confirm": {"type": "string", "description": "delete: the role id."},
                }),
            ),
            roles,
        ),
        tool(
            "suites",
            Effect::ReadOps(SUITE_READS),
            "Suites (groups of apps that are published and discovered together) of an ONLINE app; app_id is the app that anchors or joins the suite. Operations: list; get {suite_id}; create {name, description?, use_case?, tags?, member_app_ids?}; update {suite_id, name?, description?, use_case?, tags?, status?}; delete {suite_id, confirm: the suite id}; add_app {suite_id, member_app_id}; remove_app {suite_id, member_app_id}; leave {suite_id} (take app_id out of the suite); list_requests (membership requests to the suites you steer); accept_request {member_id}; decline_request {member_id}; set_visibility {suite_id, visibility: Private|Prototype|Public|PublicRequestAccess, message?} (public targets may need review); publication {suite_id} (review state).",
            app_operation_object(
                &suite_ops,
                json!({
                    "suite_id": {"type": "string"},
                    "member_app_id": {"type": "string"},
                    "member_id": {"type": "string"},
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "use_case": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "member_app_ids": {"type": "array", "items": {"type": "string"}},
                    "status": {"type": "string"},
                    "visibility": {"type": "string"},
                    "message": {"type": "string"},
                    "confirm": {"type": "string", "description": "delete: the suite id."},
                }),
            ),
            suites,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_names_map_to_bits_case_insensitively() {
        assert_eq!(
            permission_bits(&json!(["ReadTeam", "readboards"])),
            Ok(4 | 256)
        );
        assert_eq!(permission_bits(&json!("Admin")), Ok(2));
        assert_eq!(permission_bits(&json!(6)), Ok(6));
        assert_eq!(permission_bits(&json!([])), Ok(0));
    }

    #[test]
    fn unknown_permissions_and_bits_are_errors() {
        assert!(
            permission_bits(&json!(["Nope"]))
                .unwrap_err()
                .contains("Nope")
        );
        assert!(permission_bits(&json!(1_i64 << 40)).is_err());
        assert!(permission_bits(&json!(-1)).is_err());
        assert!(permission_bits(&json!(true)).is_err());
        assert!(permission_bits(&json!([1])).is_err());
    }

    #[test]
    fn bits_map_back_to_names() {
        assert_eq!(
            permission_names(1 | 1 << 27),
            vec!["Owner", "WriteDatabase"]
        );
    }

    #[test]
    fn suite_visibility_uses_the_wire_form() {
        assert_eq!(
            wire_visibility("PublicRequestAccess"),
            Ok("PUBLIC_REQUEST_ACCESS")
        );
        assert_eq!(
            wire_visibility("public_request_access"),
            Ok("PUBLIC_REQUEST_ACCESS")
        );
        assert_eq!(wire_visibility("prototype"), Ok("PROTOTYPE"));
        assert!(wire_visibility("Offline").is_err());
    }

    #[test]
    fn tools_are_registered_with_matching_reads() {
        let tools = tools();
        let names = tools.iter().map(|tool| tool.name).collect::<Vec<_>>();
        assert_eq!(names, ["team", "my_invitations", "roles", "suites"]);
        for tool in &tools {
            let operations = tool.schema["properties"]["operation"]["enum"]
                .as_array()
                .unwrap();
            assert!(tool.effect.offers_reads());
            for read in ["list", "list_members", "my_invites", "permissions"] {
                let known = operations.iter().any(|operation| operation == read);
                assert_eq!(
                    tool.effect.read_only_for(&json!({"operation": read})),
                    known && tool.effect.offers_reads() && read_listed(tool.name, read),
                    "{} {read}",
                    tool.name
                );
            }
        }
    }

    fn read_listed(tool: &str, operation: &str) -> bool {
        match tool {
            "team" => TEAM_READS,
            "roles" => ROLE_READS,
            "suites" => SUITE_READS,
            _ => INVITATION_READS,
        }
        .contains(&operation)
    }

    #[test]
    fn query_paging_and_paths_are_encoded() {
        assert_eq!(
            paged("/team", &json!({"limit": 10})),
            "/team?offset=0&limit=10"
        );
        assert_eq!(segment("a/b"), "a%2Fb");
    }
}
