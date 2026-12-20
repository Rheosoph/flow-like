//! Connectors of local bots: the MCP servers, OAuth accounts and CalDAV calendars the person
//! attached. The same rules as the API's, except the URL may be http and point anywhere (this is
//! the person's own machine) and the account's sign-in stays in the desktop's native OAuth store,
//! so no grant is kept here. A CalDAV password, and the sign-in of an MCP server signed in at its
//! own authorization server, are sealed with the bot secrets' key; a CalDAV account's calendars
//! come from the desktop's discovery ([`LocalBotStore::set_connector_calendars`]).

use std::collections::BTreeMap;

use crate::{
    LocalBotStore,
    bots::{bot_exists, bot_not_found, sealing_refused},
    cipher,
    error::{Error, Result},
    store::{now_micros, timestamp},
};
use flow_like_types::{
    bot_connector::{
        BotConnector, CALDAV_PROVIDER, CalDavCalendarInfo, ConnectorAuth, ConnectorKind,
        ConnectorPolicy, ConnectorToolInfo, CreateBotConnector, MAX_CALDAV_CALENDARS,
        MAX_CONNECTORS_PER_BOT, MAX_SCOPES, MAX_TOOLS_SNAPSHOT, MAX_URL_CHARS, UpdateBotConnector,
        choose_calendar, validate_label, validate_tool_policies, validate_username,
    },
    create_id,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

const COLUMNS: &str = "id, bot_id, kind, label, provider_id, url, auth, scopes, default_policy, tool_policies, tools_snapshot, updated_at, confirmed_hashes, calendar_url, calendars, password IS NOT NULL";
const MAX_PASSWORD_CHARS: usize = 1024;

fn json_or_default<T: serde::de::DeserializeOwned + Default>(stored: &str) -> T {
    serde_json::from_str(stored).unwrap_or_default()
}

fn read_connector(row: &Row<'_>) -> rusqlite::Result<BotConnector> {
    let kind: String = row.get(2)?;
    let auth: String = row.get(6)?;
    let scopes: String = row.get(7)?;
    let policy: String = row.get(8)?;
    let policies: String = row.get(9)?;
    let tools: String = row.get(10)?;
    Ok(BotConnector {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        kind: ConnectorKind::from_column(&kind).unwrap_or(ConnectorKind::Mcp),
        label: row.get(3)?,
        provider_id: row.get(4)?,
        url: row.get(5)?,
        auth: json_or_default::<ConnectorAuth>(&auth),
        has_grant: row.get(15)?,
        scopes: json_or_default::<Vec<String>>(&scopes),
        default_policy: ConnectorPolicy::from_column(&policy).unwrap_or(ConnectorPolicy::Ask),
        tool_policies: json_or_default::<BTreeMap<String, ConnectorPolicy>>(&policies),
        tools_snapshot: json_or_default::<Vec<ConnectorToolInfo>>(&tools),
        updated_at: timestamp(row.get(11)?).to_rfc3339(),
        confirmed_hashes: json_or_default::<BTreeMap<String, String>>(&row.get::<_, String>(12)?),
        calendar_url: row.get(13)?,
        calendars: json_or_default::<Vec<CalDavCalendarInfo>>(&row.get::<_, String>(14)?),
    })
}

/// How many values this device keeps sealed with the secrets' key: bot secrets and CalDAV
/// passwords. A key is only made while there are none.
pub(crate) fn sealed_values(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "SELECT (SELECT COUNT(*) FROM bot_secrets)
              + (SELECT COUNT(*) FROM bot_connectors WHERE password IS NOT NULL)",
        [],
        |row| row.get(0),
    )?)
}

/// The name a CalDAV password is sealed under.
fn password_name(connector_id: &str) -> String {
    format!("connector:{connector_id}")
}

/// A CalDAV password as the person typed it; never trimmed, never echoed.
fn checked_password(grant: Option<&str>) -> Result<&str> {
    let password = grant
        .filter(|password| !password.trim().is_empty())
        .ok_or_else(|| {
            Error::invalid(
                "A CalDAV calendar needs its password (for iCloud an app-specific password)",
            )
        })?;
    if password.chars().count() > MAX_PASSWORD_CHARS || password.chars().any(char::is_control) {
        return Err(Error::invalid(format!(
            "The password has at most {MAX_PASSWORD_CHARS} characters and no control characters"
        )));
    }
    Ok(password)
}

fn require_bot(db: &Connection, bot_id: &str) -> Result<()> {
    if bot_exists(db, bot_id)? {
        Ok(())
    } else {
        Err(bot_not_found(bot_id))
    }
}

fn find(db: &Connection, bot_id: &str, connector_id: &str) -> Result<BotConnector> {
    db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM bot_connectors WHERE id = ?1 AND bot_id = ?2"
    ))?
    .query_row(params![connector_id, bot_id], read_connector)
    .optional()?
    .ok_or_else(|| Error::not_found(format!("Connector '{connector_id}' not found")))
}

fn label_free(db: &Connection, bot_id: &str, label: &str, except: Option<&str>) -> Result<()> {
    let taken: i64 = db.query_row(
        "SELECT COUNT(*) FROM bot_connectors WHERE bot_id = ?1 AND lower(label) = lower(?2) AND id <> ?3",
        params![bot_id, label, except.unwrap_or_default()],
        |row| row.get(0),
    )?;
    if taken > 0 {
        return Err(Error::invalid(format!(
            "Bot '{bot_id}' already has a connector called '{label}'"
        )));
    }
    Ok(())
}

fn room_for_one(db: &Connection, bot_id: &str) -> Result<()> {
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM bot_connectors WHERE bot_id = ?1",
        [bot_id],
        |row| row.get(0),
    )?;
    if count >= MAX_CONNECTORS_PER_BOT as i64 {
        return Err(Error::invalid(format!(
            "Bot '{bot_id}' already has {MAX_CONNECTORS_PER_BOT} connectors"
        )));
    }
    Ok(())
}

/// Where a finished MCP sign-in goes.
pub enum McpSignInTarget {
    New {
        label: String,
        url: String,
        default_policy: Option<ConnectorPolicy>,
    },
    /// The connector signed in again; `url` is the one the sign-in started for.
    Existing { connector_id: String, url: String },
}

fn checked_url(raw: &str) -> Result<String> {
    let raw = raw.trim();
    let invalid = |why: &str| Error::invalid(format!("The server URL {why}"));
    if raw.chars().count() > MAX_URL_CHARS {
        return Err(invalid("is too long"));
    }
    let (scheme, rest) = raw
        .split_once("://")
        .ok_or_else(|| invalid("must start with http:// or https://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !matches!(scheme, "http" | "https") || authority.is_empty() || authority.contains('@') {
        return Err(invalid(
            "must be an http or https URL without a user name or password",
        ));
    }
    Ok(raw.to_string())
}

impl LocalBotStore {
    pub fn connectors(&self, bot_id: &str) -> Result<Vec<BotConnector>> {
        self.read(|db| {
            require_bot(db, bot_id)?;
            let mut statement = db.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM bot_connectors WHERE bot_id = ?1 ORDER BY created_at, id"
            ))?;
            let rows = statement
                .query_map([bot_id], read_connector)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    pub fn create_connector(
        &self,
        bot_id: &str,
        request: CreateBotConnector,
    ) -> Result<BotConnector> {
        let label = validate_label(&request.label).map_err(Error::invalid)?;
        if request.scopes.len() > MAX_SCOPES {
            return Err(Error::invalid(format!("At most {MAX_SCOPES} scopes")));
        }
        let mut auth = request.auth.clone();
        let (url, provider_id) = match (request.kind, &request.auth) {
            (ConnectorKind::Caldav, ConnectorAuth::Basic { username }) => {
                auth = ConnectorAuth::Basic {
                    username: validate_username(username).map_err(Error::invalid)?,
                };
                let url = checked_url(request.url.as_deref().ok_or_else(|| {
                    Error::invalid("A CalDAV calendar needs the address of its server")
                })?)?;
                (Some(url), Some(CALDAV_PROVIDER.to_string()))
            }
            (ConnectorKind::Caldav, _) => {
                return Err(Error::invalid(
                    "A CalDAV calendar signs in with a user name and password: use auth type basic",
                ));
            }
            (_, ConnectorAuth::McpOauth { .. }) => {
                return Err(Error::invalid(
                    "An MCP server is signed in with OAuth through its sign-in, not attached directly",
                ));
            }
            (_, ConnectorAuth::Basic { .. }) => {
                return Err(Error::invalid(
                    "Only a CalDAV calendar signs in with a user name and password",
                ));
            }
            (ConnectorKind::Mcp, auth) => {
                let url = checked_url(
                    request
                        .url
                        .as_deref()
                        .ok_or_else(|| Error::invalid("An MCP server needs a URL"))?,
                )?;
                let provider = match auth {
                    ConnectorAuth::Oauth { provider_id } => Some(provider_id.clone()),
                    _ => None,
                };
                (Some(url), provider)
            }
            (ConnectorKind::Oauth, ConnectorAuth::Oauth { provider_id }) => {
                (None, Some(provider_id.clone()))
            }
            (ConnectorKind::Oauth, _) => {
                return Err(Error::invalid(
                    "An account needs a provider: use auth type oauth",
                ));
            }
        };
        if let ConnectorAuth::Secret { name } = &request.auth
            && !flow_like_types::bot_message::is_secret_name(name)
        {
            return Err(Error::invalid("The secret name is invalid"));
        }
        let id = format!("bc_{}", create_id());
        let password = match request.kind {
            ConnectorKind::Caldav => Some(self.seal_password(
                bot_id,
                &id,
                checked_password(request.grant.as_deref())?,
            )?),
            _ => None,
        };
        self.write(|tx, _changes| {
            require_bot(tx, bot_id)?;
            room_for_one(tx, bot_id)?;
            label_free(tx, bot_id, &label, None)?;
            let now = now_micros();
            tx.execute(
                "INSERT INTO bot_connectors (id, bot_id, kind, label, provider_id, url, auth, scopes,
                     default_policy, created_at, updated_at, password)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
                params![
                    id,
                    bot_id,
                    request.kind.column(),
                    label,
                    provider_id,
                    url,
                    serde_json::to_string(&auth).unwrap_or_default(),
                    serde_json::json!(request.scopes).to_string(),
                    request
                        .default_policy
                        .unwrap_or(ConnectorPolicy::Ask)
                        .column(),
                    now,
                    password
                ],
            )?;
            find(tx, bot_id, &id)
        })
    }

    /// Seals a CalDAV password with the secrets' key, making the key while nothing is sealed.
    fn seal_password(&self, bot_id: &str, connector_id: &str, password: &str) -> Result<Vec<u8>> {
        let stored = self.read(sealed_values)?;
        let key = self
            .secret_key(stored == 0)
            .map_err(|error| sealing_refused(error, stored))?;
        cipher::seal(&key, bot_id, &password_name(connector_id), password)
    }

    /// The password of a CalDAV connector, opened with this device's key.
    pub fn connector_password(&self, bot_id: &str, connector_id: &str) -> Result<String> {
        self.open_connector_value(bot_id, connector_id, || {
            format!(
                "The password of connector '{connector_id}' can't be read on this device; enter it again"
            )
        })
    }

    /// The sign-in of an MCP server signed in with OAuth, as [`Self::attach_mcp_sign_in`] kept it.
    pub fn connector_mcp_grant(&self, bot_id: &str, connector_id: &str) -> Result<String> {
        self.open_connector_value(bot_id, connector_id, || {
            format!(
                "The sign-in of connector '{connector_id}' can't be read on this device; sign in again"
            )
        })
    }

    fn open_connector_value(
        &self,
        bot_id: &str,
        connector_id: &str,
        lost: impl Fn() -> String,
    ) -> Result<String> {
        let sealed: Option<Vec<u8>> = self.read(|db| {
            find(db, bot_id, connector_id)?;
            Ok(db.query_row(
                "SELECT password FROM bot_connectors WHERE id = ?1 AND bot_id = ?2",
                params![connector_id, bot_id],
                |row| row.get(0),
            )?)
        })?;
        let sealed = sealed.ok_or_else(|| Error::invalid(lost()))?;
        let key = self
            .secret_key(false)
            .map_err(|error| sealing_refused(error, 1))?;
        cipher::open(&key, bot_id, &password_name(connector_id), &sealed)
            .map(|value| value.to_string())
            .map_err(|_| Error::invalid(lost()))
    }

    /// The label a new connector would get: valid, free on the bot, and room for one more.
    pub fn check_new_connector(&self, bot_id: &str, label: &str) -> Result<String> {
        let label = validate_label(label).map_err(Error::invalid)?;
        self.read(|db| {
            require_bot(db, bot_id)?;
            room_for_one(db, bot_id)?;
            label_free(db, bot_id, &label, None)?;
            Ok(label.clone())
        })
    }

    /// Keeps a finished MCP sign-in: a new connector for `target` New, or the sign-in of an
    /// existing MCP server replaced. `grant` is sealed with the secrets' key.
    pub fn attach_mcp_sign_in(
        &self,
        bot_id: &str,
        target: McpSignInTarget,
        issuer: &str,
        grant: &str,
    ) -> Result<BotConnector> {
        let auth = serde_json::to_string(&ConnectorAuth::McpOauth {
            issuer: issuer.to_string(),
        })
        .unwrap_or_default();
        match target {
            McpSignInTarget::New {
                label,
                url,
                default_policy,
            } => {
                let label = validate_label(&label).map_err(Error::invalid)?;
                let url = checked_url(&url)?;
                let id = format!("bc_{}", create_id());
                let sealed = self.seal_password(bot_id, &id, grant)?;
                self.write(|tx, _changes| {
                    require_bot(tx, bot_id)?;
                    room_for_one(tx, bot_id)?;
                    label_free(tx, bot_id, &label, None)?;
                    let now = now_micros();
                    tx.execute(
                        "INSERT INTO bot_connectors (id, bot_id, kind, label, provider_id, url, auth,
                             scopes, default_policy, created_at, updated_at, password)
                         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, '[]', ?7, ?8, ?8, ?9)",
                        params![
                            id,
                            bot_id,
                            ConnectorKind::Mcp.column(),
                            label,
                            url,
                            auth,
                            default_policy.unwrap_or(ConnectorPolicy::Ask).column(),
                            now,
                            sealed
                        ],
                    )?;
                    find(tx, bot_id, &id)
                })
            }
            McpSignInTarget::Existing { connector_id, url } => {
                let sealed = self.seal_password(bot_id, &connector_id, grant)?;
                self.write(|tx, _changes| {
                    let current = find(tx, bot_id, &connector_id)?;
                    if current.kind != ConnectorKind::Mcp
                        || current.url.as_deref() != Some(url.as_str())
                    {
                        return Err(Error::invalid(format!(
                            "Connector '{connector_id}' changed while it was signing in; sign in again"
                        )));
                    }
                    tx.execute(
                        "UPDATE bot_connectors SET auth = ?1, provider_id = NULL, password = ?2,
                             updated_at = ?3 WHERE id = ?4 AND bot_id = ?5",
                        params![auth, sealed, now_micros(), connector_id, bot_id],
                    )?;
                    find(tx, bot_id, &connector_id)
                })
            }
        }
    }

    /// Replaces the sealed sign-in of an MCP server signed in with OAuth, after a refresh.
    pub fn set_connector_mcp_grant(
        &self,
        bot_id: &str,
        connector_id: &str,
        grant: &str,
    ) -> Result<()> {
        let sealed = self.seal_password(bot_id, connector_id, grant)?;
        self.write(|tx, _changes| {
            let current = find(tx, bot_id, connector_id)?;
            if !matches!(current.auth, ConnectorAuth::McpOauth { .. }) {
                return Err(Error::invalid(format!(
                    "Connector '{connector_id}' is not signed in with OAuth"
                )));
            }
            tx.execute(
                "UPDATE bot_connectors SET password = ?1 WHERE id = ?2 AND bot_id = ?3",
                params![sealed, connector_id, bot_id],
            )?;
            Ok(())
        })
    }

    /// Keeps the calendars a CalDAV discovery found. `wanted` picks the calendar (it must be one
    /// of them); without it the current one stays while it is listed, else the first writable.
    pub fn set_connector_calendars(
        &self,
        bot_id: &str,
        connector_id: &str,
        mut calendars: Vec<CalDavCalendarInfo>,
        wanted: Option<&str>,
    ) -> Result<BotConnector> {
        calendars.truncate(MAX_CALDAV_CALENDARS);
        self.write(|tx, _changes| {
            let current = find(tx, bot_id, connector_id)?;
            if current.kind != ConnectorKind::Caldav {
                return Err(Error::invalid("Only a CalDAV connector has calendars"));
            }
            let chosen = match wanted.map(str::trim).filter(|wanted| !wanted.is_empty()) {
                Some(wanted) => {
                    Some(choose_calendar(&calendars, Some(wanted)).map_err(Error::invalid)?)
                }
                None => current
                    .calendar_url
                    .filter(|url| calendars.iter().any(|calendar| &calendar.url == url))
                    .or_else(|| choose_calendar(&calendars, None).ok()),
            };
            tx.execute(
                "UPDATE bot_connectors SET calendars = ?1, calendar_url = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![
                    serde_json::json!(calendars).to_string(),
                    chosen,
                    now_micros(),
                    connector_id
                ],
            )?;
            find(tx, bot_id, connector_id)
        })
    }

    pub fn update_connector(
        &self,
        bot_id: &str,
        connector_id: &str,
        request: UpdateBotConnector,
    ) -> Result<BotConnector> {
        let kind = self.read(|db| find(db, bot_id, connector_id))?.kind;
        let password = match (kind, request.grant.as_deref()) {
            (ConnectorKind::Caldav, Some(grant)) if !grant.trim().is_empty() => {
                Some(self.seal_password(bot_id, connector_id, checked_password(Some(grant))?)?)
            }
            _ => None,
        };
        self.write(|tx, _changes| {
            let current = find(tx, bot_id, connector_id)?;
            if let Some(password) = &password {
                tx.execute(
                    "UPDATE bot_connectors SET password = ?1 WHERE id = ?2",
                    params![password, connector_id],
                )?;
            }
            if let Some(wanted) = request.calendar_url.as_deref() {
                if current.kind != ConnectorKind::Caldav {
                    return Err(Error::invalid(
                        "Only a CalDAV connector has a calendar to choose",
                    ));
                }
                let chosen =
                    choose_calendar(&current.calendars, Some(wanted)).map_err(Error::invalid)?;
                tx.execute(
                    "UPDATE bot_connectors SET calendar_url = ?1 WHERE id = ?2",
                    params![chosen, connector_id],
                )?;
            }
            let label = match &request.label {
                Some(label) => {
                    let label = validate_label(label).map_err(Error::invalid)?;
                    label_free(tx, bot_id, &label, Some(connector_id))?;
                    label
                }
                None => current.label.clone(),
            };
            let policies = match &request.tool_policies {
                Some(policies) => {
                    validate_tool_policies(policies).map_err(Error::invalid)?;
                    policies.clone()
                }
                None => current.tool_policies.clone(),
            };
            let mut hashes = current.confirmed_hashes.clone();
            let hash_of = |name: &str| {
                current
                    .tools_snapshot
                    .iter()
                    .find(|tool| tool.name == name)
                    .map(|tool| tool.schema_hash.clone())
            };
            if request.tool_policies.is_some() {
                for (name, policy) in &policies {
                    if current.tool_policies.get(name) != Some(policy)
                        && let Some(hash) = hash_of(name)
                    {
                        hashes.insert(name.clone(), hash);
                    }
                }
                hashes.retain(|name, _| policies.contains_key(name));
            }
            for name in &request.confirm_tools {
                if let Some(hash) = hash_of(name) {
                    hashes.insert(name.clone(), hash);
                }
            }
            let scopes = match &request.scopes {
                Some(scopes) if scopes.len() > MAX_SCOPES => {
                    return Err(Error::invalid(format!("At most {MAX_SCOPES} scopes")));
                }
                Some(scopes) => scopes.clone(),
                None => current.scopes.clone(),
            };
            tx.execute(
                "UPDATE bot_connectors SET label = ?1, default_policy = ?2, tool_policies = ?3,
                     scopes = ?4, updated_at = ?5, confirmed_hashes = ?7 WHERE id = ?6",
                params![
                    label,
                    request
                        .default_policy
                        .unwrap_or(current.default_policy)
                        .column(),
                    serde_json::json!(policies).to_string(),
                    serde_json::json!(scopes).to_string(),
                    now_micros(),
                    connector_id,
                    serde_json::json!(hashes).to_string()
                ],
            )?;
            find(tx, bot_id, connector_id)
        })
    }

    /// Stores the tool list an MCP refresh returned.
    pub fn set_connector_tools(
        &self,
        bot_id: &str,
        connector_id: &str,
        mut tools: Vec<ConnectorToolInfo>,
    ) -> Result<BotConnector> {
        tools.truncate(MAX_TOOLS_SNAPSHOT);
        self.write(|tx, _changes| {
            find(tx, bot_id, connector_id)?;
            tx.execute(
                "UPDATE bot_connectors SET tools_snapshot = ?1, updated_at = ?2 WHERE id = ?3",
                params![
                    serde_json::json!(tools).to_string(),
                    now_micros(),
                    connector_id
                ],
            )?;
            find(tx, bot_id, connector_id)
        })
    }

    pub fn delete_connector(&self, bot_id: &str, connector_id: &str) -> Result<()> {
        self.write(|tx, _changes| {
            find(tx, bot_id, connector_id)?;
            tx.execute(
                "DELETE FROM bot_connectors WHERE id = ?1 AND bot_id = ?2",
                params![connector_id, bot_id],
            )?;
            Ok(())
        })
    }
}
