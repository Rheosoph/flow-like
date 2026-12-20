//! Benchmark of bot turns on a hosted model. Each task is a 1:1 conversation with an operations
//! bot; every turn goes through the account host (claim, transcript, memory, approvals) and the
//! core bot run, the model and the decision model answer from OpenRouter, and a fixture company
//! (orders and payments, support, inventory) answers the app tools: SQL runs on DataFusion, app
//! events compute their answers, and each tool waits a fixed time like a real backend. Each turn
//! records where its time went (the run's `bot_turn_latency` record, first activity, first text,
//! first tool), what it cost, and whether its answer holds.
//!
//! Ignored by default: every run spends tokens. With an OpenRouter key in `FLOW_LIKE_BENCH_KEY`:
//! `cargo test -p flow-like-bot-host --test turn_bench -- --ignored --nocapture turn_bench_run`
//!
//! - `FLOW_LIKE_BENCH_MODEL`: the chat model (default `anthropic/claude-sonnet-5.5`)
//! - `FLOW_LIKE_BENCH_DECISION`: the decision model (default `~perplexity/pplx-decider-latest`,
//!   `none` runs without one)
//! - `FLOW_LIKE_BENCH_CASES`: task ids or tiers (`simple`, `medium`, `complex`, `robust`),
//!   comma-separated
//! - `FLOW_LIKE_BENCH_REPEATS` (default 3), `FLOW_LIKE_BENCH_CONCURRENCY` (default 2)
//! - `FLOW_LIKE_BENCH_SIDE_BY_SIDE`: read-only event calls one app runs at once (default 4; 1
//!   runs every call into one app after the one before)
//! - `FLOW_LIKE_BENCH_LABEL` (default the git revision), `FLOW_LIKE_BENCH_OUT` (a `.jsonl` file)
//!
//! Compare two runs: `FLOW_LIKE_BENCH_COMPARE=base.jsonl,new.jsonl … -- --ignored --nocapture
//! turn_bench_compare`.

mod support;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, NaiveDate, TimeDelta, Utc};
use flow_like::{
    bit::{Bit, BitTypes, LLMParameters, SystemOneParameters},
    flow::copilot::{
        BotRunContext, BotToolHost, BotToolset, ChatMessage, HostTools, PlatformContextInput,
        bot_platform_context,
        bot_run::run_bot_chat_with_triage,
        bot_thinking,
        memory_open::{MemoryModels, open_headless_memory},
        platform::PlatformToolBridge,
    },
    flow::execution::ExecutionEnvironment,
    flow_like_model_provider::provider::{
        ModelProvider, ModelProviderConfiguration, OpenAIConfig, OpenRouterConfig,
    },
    flow_like_storage::{
        arrow::json::{ArrayWriter, ReaderBuilder, reader::infer_json_schema_from_iterator},
        datafusion::{datasource::MemTable, prelude::SessionContext},
        lancedb::Connection,
    },
    profile::{Profile, ProfileCustomBit},
    state::{FlowLikeConfig, FlowLikeState},
    utils::http::HTTPClient,
};
use flow_like_bot_host::{
    AccountConfig, AccountHost,
    bridge::ToolEnvBridge,
    host::{RunError, TurnJob, TurnRunner},
    hub::{Claimed, HubFailure, TurnHub, TurnSession},
    rule,
};
use flow_like_local_bots::InboxEntry;
use flow_like_types::{
    bot::BotCapability,
    bot_turn::{BotTurn, TurnAudience, TurnHostKind, TurnStatus},
    inbox::ConversationKind,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt::Debug,
    io::{BufRead, Write},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, atomic::AtomicBool},
    time::{Duration, Instant},
};
use support::{
    EMBEDDING_BIT, Quiet, embedding_bit, embedding_endpoint, entry, live, query_number,
    tool_started, workspace,
};
use tokio::{sync::Semaphore, task::JoinSet};
use tracing::{
    Event, Instrument, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id},
};
use tracing_subscriber::{
    Layer,
    filter::LevelFilter,
    layer::{Context, SubscriberExt},
    registry::LookupSpan,
};

const HOST: &str = "desktop:turn-bench";
const OWNER_ID: &str = "user_alex";
const OWNER_NAME: &str = "Alex";
const CHAT_BIT: &str = "turn-bench-chat";
const DECISION_BIT: &str = "turn-bench-decision";
const DEFAULT_MODEL: &str = "anthropic/claude-sonnet-5.5";
const DEFAULT_DECISION: &str = "~perplexity/pplx-decider-latest";
const TURN_LIMIT: Duration = Duration::from_secs(6 * 60);
/// The owner reads a reply before writing the next message.
const READING_PAUSE: Duration = Duration::from_secs(3);
const EVENT_DELAY: Duration = Duration::from_millis(600);
/// Events whose runs change something; every other event only reads.
const WRITING_EVENTS: [&str; 1] = ["issue_refund"];
/// Calls of read-only events one app runs at once, as on a plan without a concurrency limit.
const SIDE_BY_SIDE_READS: usize = 4;
const QUERY_DELAY: Duration = Duration::from_millis(250);
const LOOKUP_DELAY: Duration = Duration::from_millis(150);
const BOT_NAME: &str = "Ops";
const BOT_DESCRIPTION: &str =
    "Brightworks' operations assistant: orders, payments, support and stock.";
const BOT_INSTRUCTIONS: &str = "You are the operations assistant of Brightworks, a small B2B parts \
    distributor. Facts about orders, payments, support tickets and stock come from the company's \
    apps (Orders, Support, Inventory): look them up instead of guessing, and give exact figures \
    in EUR. Keep answers short and concrete.";
const ORDERS: &str = "app_orders";
const SUPPORT: &str = "app_support";
const INVENTORY: &str = "app_inventory";

// ---------------------------------------------------------------------------------------------
// The fixture company

type Answer = fn(&Company, &Value) -> Result<Value, String>;

struct AppEvent {
    id: &'static str,
    description: &'static str,
    inputs: &'static [(&'static str, &'static str)],
    answer: Answer,
}

struct App {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    tables: Vec<(&'static str, Vec<Value>)>,
    events: Vec<AppEvent>,
}

struct Company {
    apps: Vec<App>,
}

impl Company {
    fn app(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|app| app.id == id)
    }

    fn rows(&self, table: &str) -> &[Value] {
        self.apps
            .iter()
            .flat_map(|app| app.tables.iter())
            .find(|(name, _)| *name == table)
            .map_or(&[], |(_, rows)| rows.as_slice())
    }

    fn find(&self, table: &str, column: &str, value: &str) -> Option<&Value> {
        self.rows(table).iter().find(|row| {
            row[column]
                .as_str()
                .is_some_and(|cell| cell.eq_ignore_ascii_case(value))
        })
    }

    fn app_of_table(&self, table: &str) -> Option<&App> {
        self.apps
            .iter()
            .find(|app| app.tables.iter().any(|(name, _)| *name == table))
    }
}

fn order(id: &str, customer: &str, region: &str, status: &str, amount: f64, on: &str) -> Value {
    json!({ "order_id": id, "customer": customer, "region": region, "status": status,
            "amount_eur": amount, "ordered_on": on })
}

fn payment(id: &str, order: &str, customer: &str, amount: f64, on: &str, method: &str) -> Value {
    json!({ "payment_id": id, "order_id": order, "customer": customer, "amount_eur": amount,
            "charged_on": on, "method": method })
}

fn ticket(
    id: &str,
    customer: &str,
    priority: &str,
    status: &str,
    subject: &str,
    on: &str,
) -> Value {
    json!({ "ticket_id": id, "customer": customer, "priority": priority, "status": status,
            "subject": subject, "opened_on": on })
}

fn stock(sku: &str, name: &str, on_hand: i64, reorder: i64, cost: f64, supplier: &str) -> Value {
    json!({ "sku": sku, "name": name, "on_hand": on_hand, "reorder_point": reorder,
            "unit_cost_eur": cost, "supplier": supplier })
}

/// 240 outgoing shipments from 2026-11-01 to 2026-12-15, more than one query page holds.
fn shipments() -> Vec<Value> {
    const REGIONS: [&str; 4] = ["North", "South", "East", "West"];
    const SKUS: [&str; 6] = ["A-100", "A-200", "B-310", "B-420", "C-550", "C-660"];
    let first = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
    (0..240)
        .map(|index: usize| {
            json!({
                "shipment_id": format!("S-{}", 2000 + index),
                "region": REGIONS[index % 4],
                "sku": SKUS[(index / 4) % 6],
                "units": 5 + (index * 7) % 40,
                "shipped_on": (first + TimeDelta::days(((index * 11) % 45) as i64)).to_string(),
            })
        })
        .collect()
}

fn company() -> Company {
    Company {
        apps: vec![
            App {
                id: ORDERS,
                name: "Orders",
                description: "Customer orders and the payments charged for them.",
                tables: vec![
                    (
                        "orders",
                        vec![
                            order(
                                "O-1001",
                                "Contoso",
                                "North",
                                "completed",
                                1200.0,
                                "2026-11-03",
                            ),
                            order(
                                "O-1002",
                                "Fabrikam",
                                "South",
                                "completed",
                                860.0,
                                "2026-11-05",
                            ),
                            order(
                                "O-1003",
                                "Northwind",
                                "West",
                                "completed",
                                2450.0,
                                "2026-11-08",
                            ),
                            order("O-1004", "Contoso", "North", "open", 640.0, "2026-11-12"),
                            order(
                                "O-1005",
                                "Tailspin",
                                "East",
                                "completed",
                                1530.0,
                                "2026-11-14",
                            ),
                            order(
                                "O-1006",
                                "Fabrikam",
                                "South",
                                "completed",
                                1240.5,
                                "2026-11-18",
                            ),
                            order(
                                "O-1007",
                                "Northwind",
                                "West",
                                "cancelled",
                                300.0,
                                "2026-11-20",
                            ),
                            order(
                                "O-1008",
                                "Litware",
                                "East",
                                "completed",
                                980.0,
                                "2026-11-22",
                            ),
                            order(
                                "O-1009",
                                "Contoso",
                                "North",
                                "completed",
                                2100.0,
                                "2026-11-25",
                            ),
                            order("O-1010", "Tailspin", "East", "open", 455.0, "2026-11-27"),
                            order("O-1011", "Fabrikam", "South", "open", 720.0, "2026-12-02"),
                            order(
                                "O-1012",
                                "Litware",
                                "East",
                                "completed",
                                1310.0,
                                "2026-12-04",
                            ),
                            order("O-1013", "Northwind", "West", "open", 1875.0, "2026-12-06"),
                            order(
                                "O-1014",
                                "Contoso",
                                "North",
                                "completed",
                                990.0,
                                "2026-12-09",
                            ),
                        ],
                    ),
                    (
                        "payments",
                        vec![
                            payment("P-501", "O-1001", "Contoso", 1200.0, "2026-11-03", "card"),
                            payment(
                                "P-502",
                                "O-1002",
                                "Fabrikam",
                                860.0,
                                "2026-11-05",
                                "invoice",
                            ),
                            payment("P-503", "O-1003", "Northwind", 2450.0, "2026-11-08", "card"),
                            payment("P-504", "O-1005", "Tailspin", 1530.0, "2026-11-14", "card"),
                            payment("P-505", "O-1006", "Fabrikam", 1240.5, "2026-11-18", "card"),
                            payment("P-506", "O-1006", "Fabrikam", 1240.5, "2026-11-18", "card"),
                            payment("P-507", "O-1008", "Litware", 980.0, "2026-11-22", "invoice"),
                            payment("P-508", "O-1009", "Contoso", 2100.0, "2026-11-25", "card"),
                            payment("P-509", "O-1012", "Litware", 1310.0, "2026-12-04", "card"),
                            payment("P-510", "O-1014", "Contoso", 990.0, "2026-12-09", "card"),
                        ],
                    ),
                ],
                events: vec![
                    AppEvent {
                        id: "order_status",
                        description: "Status, carrier and expected delivery of one order.",
                        inputs: &[("order_id", "string")],
                        answer: order_status,
                    },
                    AppEvent {
                        id: "customer_summary",
                        description: "A customer's open orders, lifetime revenue and account manager.",
                        inputs: &[("customer", "string")],
                        answer: customer_summary,
                    },
                    AppEvent {
                        id: "live_tracking",
                        description: "Live carrier tracking of an open order: tracking number and where the parcel is now.",
                        inputs: &[("order_id", "string")],
                        answer: live_tracking,
                    },
                    AppEvent {
                        id: "issue_refund",
                        description: "Refunds an amount of a paid order to the customer.",
                        inputs: &[
                            ("order_id", "string"),
                            ("amount_eur", "number"),
                            ("reason", "string"),
                        ],
                        answer: issue_refund,
                    },
                ],
            },
            App {
                id: SUPPORT,
                name: "Support",
                description: "Customer support tickets.",
                tables: vec![(
                    "tickets",
                    vec![
                        ticket(
                            "T-301",
                            "Contoso",
                            "high",
                            "open",
                            "Invoice missing for O-1009",
                            "2026-12-10",
                        ),
                        ticket(
                            "T-302",
                            "Fabrikam",
                            "high",
                            "open",
                            "Charged twice for a November order",
                            "2026-12-11",
                        ),
                        ticket(
                            "T-303",
                            "Litware",
                            "low",
                            "closed",
                            "Change delivery address",
                            "2026-12-01",
                        ),
                        ticket(
                            "T-304",
                            "Northwind",
                            "high",
                            "open",
                            "Order O-1013 is late",
                            "2026-12-12",
                        ),
                        ticket(
                            "T-305",
                            "Tailspin",
                            "medium",
                            "open",
                            "Asks for a bulk discount",
                            "2026-12-12",
                        ),
                        ticket(
                            "T-306",
                            "Contoso",
                            "low",
                            "open",
                            "Add a second admin user",
                            "2026-12-13",
                        ),
                    ],
                )],
                events: vec![AppEvent {
                    id: "ticket_detail",
                    description: "The latest message of a ticket and the hours left on its SLA.",
                    inputs: &[("ticket_id", "string")],
                    answer: ticket_detail,
                }],
            },
            App {
                id: INVENTORY,
                name: "Inventory",
                description: "Stock levels, reorder points, supplier quotes and outgoing shipments.",
                tables: vec![
                    (
                        "stock",
                        vec![
                            stock("A-100", "Steel bracket", 420, 300, 2.4, "Acme"),
                            stock("A-200", "Hinge set", 85, 150, 5.1, "Acme"),
                            stock("B-310", "Cable gland", 40, 120, 1.25, "Brightline"),
                            stock("B-420", "Panel screws (100)", 900, 400, 3.8, "Brightline"),
                            stock("C-550", "Control relay", 12, 30, 18.9, "Corelec"),
                            stock("C-660", "Fuse block", 64, 60, 7.75, "Corelec"),
                        ],
                    ),
                    ("shipments", shipments()),
                ],
                events: vec![
                    AppEvent {
                        id: "stock_level",
                        description: "On-hand, reserved and available units of one SKU.",
                        inputs: &[("sku", "string")],
                        answer: stock_level,
                    },
                    AppEvent {
                        id: "reorder_quote",
                        description: "The supplier's price and lead time for a quantity of one SKU. 10% off from 200 units.",
                        inputs: &[("sku", "string"), ("quantity", "integer")],
                        answer: reorder_quote,
                    },
                ],
            },
        ],
    }
}

fn text_arg<'a>(payload: &'a Value, name: &str) -> Result<&'a str, String> {
    payload[name]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("The payload needs the string '{name}'."))
}

fn number_arg(payload: &Value, name: &str) -> Result<f64, String> {
    match &payload[name] {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| format!("The payload needs the number '{name}'."))
}

fn cents(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn order_status(company: &Company, payload: &Value) -> Result<Value, String> {
    let id = text_arg(payload, "order_id")?;
    let order = company
        .find("orders", "order_id", id)
        .ok_or_else(|| format!("There is no order {id}."))?;
    let mut status = json!({
        "order_id": order["order_id"], "customer": order["customer"],
        "status": order["status"], "amount_eur": order["amount_eur"],
    });
    if order["status"] == "open" {
        let ordered = NaiveDate::parse_from_str(order["ordered_on"].as_str().unwrap(), "%Y-%m-%d")
            .map_err(|error| error.to_string())?;
        status["carrier"] = json!("DHL");
        status["expected_delivery"] = json!((ordered + TimeDelta::days(14)).to_string());
    }
    Ok(status)
}

fn live_tracking(company: &Company, payload: &Value) -> Result<Value, String> {
    let id = text_arg(payload, "order_id")?;
    let order = company
        .find("orders", "order_id", id)
        .ok_or_else(|| format!("There is no order {id}."))?;
    if order["status"] != "open" {
        return Err(format!("Order {id} is not in transit."));
    }
    let id = order["order_id"].as_str().unwrap_or(id);
    Ok(json!({
        "order_id": id, "carrier": "DHL",
        "tracking_number": format!("JD0146{}", id.trim_start_matches("O-")),
        "location": if id == "O-1013" { "Leipzig hub, held for customs papers" } else { "Out for delivery" },
    }))
}

fn account_manager(customer: &str) -> &'static str {
    match customer {
        "Contoso" => "Jonas",
        "Fabrikam" => "Mia",
        "Northwind" => "Lea",
        "Tailspin" => "Tom",
        _ => "Ana",
    }
}

fn customer_summary(company: &Company, payload: &Value) -> Result<Value, String> {
    let wanted = text_arg(payload, "customer")?;
    let orders: Vec<&Value> = company
        .rows("orders")
        .iter()
        .filter(|order| {
            order["customer"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
        })
        .collect();
    let Some(first) = orders.first() else {
        return Err(format!("There is no customer {wanted}."));
    };
    let name = first["customer"].as_str().unwrap_or(wanted);
    let total = |status: &str| -> f64 {
        cents(
            orders
                .iter()
                .filter(|order| order["status"] == status)
                .filter_map(|order| order["amount_eur"].as_f64())
                .sum(),
        )
    };
    Ok(json!({
        "customer": name,
        "open_orders": orders.iter().filter(|order| order["status"] == "open").count(),
        "open_value_eur": total("open"),
        "completed_revenue_eur": total("completed"),
        "account_manager": account_manager(name),
    }))
}

fn issue_refund(company: &Company, payload: &Value) -> Result<Value, String> {
    let id = text_arg(payload, "order_id")?;
    let amount = number_arg(payload, "amount_eur")?;
    let paid: f64 = company
        .rows("payments")
        .iter()
        .filter(|payment| payment["order_id"] == id)
        .filter_map(|payment| payment["amount_eur"].as_f64())
        .sum();
    if paid <= 0.0 {
        return Err(format!("Order {id} has no payment to refund."));
    }
    if amount <= 0.0 || amount > paid + 0.005 {
        return Err(format!(
            "The refund must be between 0 and the {paid:.2} EUR paid for {id}."
        ));
    }
    Ok(
        json!({ "refund_id": format!("R-{id}"), "order_id": id, "amount_eur": cents(amount), "status": "queued" }),
    )
}

fn ticket_detail(company: &Company, payload: &Value) -> Result<Value, String> {
    let id = text_arg(payload, "ticket_id")?;
    let ticket = company
        .find("tickets", "ticket_id", id)
        .ok_or_else(|| format!("There is no ticket {id}."))?;
    let (message, hours) = match ticket["ticket_id"].as_str().unwrap_or_default() {
        "T-301" => (
            "We still have no invoice for O-1009 and our audit is on Friday.",
            6,
        ),
        "T-302" => ("Our card statement shows 1,240.50 EUR twice on Nov 18.", 4),
        "T-304" => (
            "O-1013 was promised for last week, the line stands still without it.",
            2,
        ),
        "T-305" => (
            "Could you do 8% off if we commit to 5,000 EUR a quarter?",
            30,
        ),
        "T-306" => ("Please add Kim as a second admin.", 40),
        _ => ("Thanks, the address is updated.", 0),
    };
    Ok(json!({
        "ticket_id": ticket["ticket_id"], "customer": ticket["customer"],
        "priority": ticket["priority"], "status": ticket["status"],
        "last_message": message, "sla_hours_left": hours,
    }))
}

fn reserved(sku: &str) -> i64 {
    match sku {
        "A-100" => 120,
        "B-420" => 150,
        "C-660" => 4,
        _ => 0,
    }
}

fn stock_level(company: &Company, payload: &Value) -> Result<Value, String> {
    let sku = text_arg(payload, "sku")?;
    let item = company
        .find("stock", "sku", sku)
        .ok_or_else(|| format!("There is no SKU {sku}."))?;
    let sku = item["sku"].as_str().unwrap_or(sku);
    let on_hand = item["on_hand"].as_i64().unwrap_or(0);
    Ok(json!({
        "sku": sku, "name": item["name"], "on_hand": on_hand,
        "reserved": reserved(sku), "available": on_hand - reserved(sku),
    }))
}

fn lead_time(supplier: &str) -> i64 {
    match supplier {
        "Acme" => 5,
        "Brightline" => 3,
        _ => 10,
    }
}

fn reorder_quote(company: &Company, payload: &Value) -> Result<Value, String> {
    let sku = text_arg(payload, "sku")?;
    let quantity = number_arg(payload, "quantity")?;
    if quantity < 1.0 || quantity.fract() != 0.0 {
        return Err("The quantity must be a whole number of units.".into());
    }
    let item = company
        .find("stock", "sku", sku)
        .ok_or_else(|| format!("There is no SKU {sku}."))?;
    let unit = item["unit_cost_eur"].as_f64().unwrap_or_default()
        * if quantity >= 200.0 { 0.9 } else { 1.0 };
    let unit = (unit * 1000.0).round() / 1000.0;
    let supplier = item["supplier"].as_str().unwrap_or_default();
    Ok(json!({
        "sku": item["sku"], "quantity": quantity as i64, "unit_price_eur": unit,
        "total_eur": cents(unit * quantity), "supplier": supplier,
        "lead_time_days": lead_time(supplier),
    }))
}

async fn run_sql(app: &App, sql: &str) -> Result<Vec<Value>, String> {
    let failed = |error: &dyn std::fmt::Display| error.to_string();
    let context = SessionContext::new();
    for (name, rows) in &app.tables {
        let schema =
            Arc::new(infer_json_schema_from_iterator(rows.iter().map(Ok)).map_err(|e| failed(&e))?);
        let mut decoder = ReaderBuilder::new(schema.clone())
            .build_decoder()
            .map_err(|e| failed(&e))?;
        decoder.serialize(rows).map_err(|e| failed(&e))?;
        let batch = decoder
            .flush()
            .map_err(|e| failed(&e))?
            .ok_or_else(|| format!("The table {name} is empty."))?;
        let table = MemTable::try_new(schema, vec![vec![batch]]).map_err(|e| failed(&e))?;
        context
            .register_table(*name, Arc::new(table))
            .map_err(|e| failed(&e))?;
    }
    let batches = context
        .sql(sql)
        .await
        .map_err(|e| failed(&e))?
        .collect()
        .await
        .map_err(|e| failed(&e))?;
    let mut writer = ArrayWriter::new(Vec::new());
    for batch in &batches {
        writer.write(batch).map_err(|e| failed(&e))?;
    }
    writer.finish().map_err(|e| failed(&e))?;
    let bytes = writer.into_inner();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&bytes).map_err(|e| failed(&e))
}

fn columns(rows: &[Value]) -> Value {
    let Some(Value::Object(first)) = rows.first() else {
        return json!([]);
    };
    json!(
        first
            .iter()
            .map(|(name, value)| json!({
                "name": name,
                "type": match value {
                    Value::Number(number) if number.is_f64() => "float64",
                    Value::Number(_) => "int64",
                    Value::Bool(_) => "boolean",
                    _ => "utf8",
                },
            }))
            .collect::<Vec<_>>()
    )
}

fn event_listing(app: &App, with_inputs: bool) -> Value {
    json!(
        app.events
            .iter()
            .map(|event| {
                let mut listed = json!({
                    "event_id": event.id, "name": event.id,
                    "description": event.description, "kind": "headless",
                });
                if with_inputs {
                    listed["input_schema"] = json!({
                        "type": "object",
                        "properties": event.inputs.iter()
                            .map(|(name, kind)| (name.to_string(), json!({ "type": kind })))
                            .collect::<Map<String, Value>>(),
                        "required": event.inputs.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
                    });
                }
                listed
            })
            .collect::<Vec<_>>()
    )
}

fn table_listing(app: &App) -> Value {
    json!(
        app.tables
            .iter()
            .map(|(name, rows)| json!({ "table_name": name, "row_count": rows.len() }))
            .collect::<Vec<_>>()
    )
}

fn app_card(app: &App) -> Value {
    json!({ "app_id": app.id, "name": app.name, "description": app.description })
}

/// The first `live_tracking` call of a turn times out the way a run past its limit does.
const FLAKY_EVENT: &str = "live_tracking";

fn transient_failure(args: &Value) -> Value {
    json!({
        "status": "error", "app_id": args["app_id"], "event_id": args["event_id"],
        "code": "EXECUTION_TIMEOUT", "retryable": true,
        "message": "The run did not finish within 30 s and was stopped; nothing was changed. Try again.",
    })
}

fn error(tool: &str, message: impl Into<String>) -> Value {
    json!({ "status": "error", "tool": tool, "message": message.into() })
}

/// What the server's app tools answer for the fixture company, and how long they take.
async fn app_answer(company: &Company, tool: &str, args: &Value) -> Value {
    let named_app = args["app_id"].as_str().or_else(|| args["appId"].as_str());
    let table = args["table_name"]
        .as_str()
        .or_else(|| args["table"].as_str());
    let app = named_app
        .and_then(|id| company.app(id))
        .or_else(|| table.and_then(|table| company.app_of_table(table)));
    match tool {
        "list_apps" => {
            tokio::time::sleep(LOOKUP_DELAY).await;
            let apps: Vec<Value> = company
                .apps
                .iter()
                .map(|app| {
                    let mut card = app_card(app);
                    card["events"] = event_listing(app, false);
                    card["events_status"] = json!("ok");
                    card
                })
                .collect();
            json!({ "status": "ok", "complete": true, "total": apps.len(), "returned": apps.len(), "apps": apps })
        }
        "get_app_detail" | "describe_app_interface" => {
            tokio::time::sleep(LOOKUP_DELAY).await;
            let Some(app) = app else {
                return error(tool, "Name the app_id from list_apps.");
            };
            json!({ "status": "ok", "app": app_card(app), "events": event_listing(app, true),
                    "tables": table_listing(app) })
        }
        "database_tool" => {
            tokio::time::sleep(QUERY_DELAY).await;
            let Some(app) = app else {
                return error(
                    tool,
                    "Name the app_id whose tables to read (see list_apps).",
                );
            };
            let operation = args["operation"].as_str().unwrap_or("query");
            let rows = table.and_then(|table| {
                app.tables
                    .iter()
                    .find(|(name, _)| *name == table)
                    .map(|(name, rows)| (*name, rows))
            });
            match (operation, rows) {
                ("list_tables", _) => {
                    json!({ "status": "ok", "app_id": app.id, "tables": table_listing(app) })
                }
                ("describe_table", Some((name, rows))) => {
                    let mut described = json!({ "status": "ok", "table_name": name,
                        "schema": columns(rows), "row_count": rows.len() });
                    if args["include_sample"].as_bool() != Some(false) {
                        described["sample"] = json!(rows.iter().take(3).collect::<Vec<_>>());
                    }
                    described
                }
                ("query", found) => {
                    let query = &args["query"];
                    let sql = query["sql"].as_str().map(str::to_string).or_else(|| {
                        let (name, _) = found?;
                        Some(
                            match query["filter"]
                                .as_str()
                                .filter(|filter| !filter.trim().is_empty())
                            {
                                Some(filter) => format!("SELECT * FROM {name} WHERE {filter}"),
                                None => format!("SELECT * FROM {name}"),
                            },
                        )
                    });
                    let Some(sql) = sql else {
                        return error(tool, "Name the table_name, or give query.sql.");
                    };
                    let limit = args["limit"].as_u64().unwrap_or(100) as usize;
                    match run_sql(app, &sql).await {
                        Ok(rows) => {
                            let total = rows.len();
                            let page: Vec<Value> = rows.into_iter().take(limit).collect();
                            json!({ "status": "ok", "table_name": table, "total_rows": total,
                                    "row_count": page.len(), "truncated": page.len() < total,
                                    "rows": page })
                        }
                        Err(message) => error(tool, format!("The query failed: {message}")),
                    }
                }
                (_, None) => error(tool, "Name a table_name from list_tables."),
                _ => error(tool, "These tables are read-only for bots."),
            }
        }
        "call_app_event" => {
            tokio::time::sleep(EVENT_DELAY).await;
            let Some(app) = app else {
                return error(tool, "Name the app_id from list_apps.");
            };
            let event_id = args["event_id"].as_str().unwrap_or_default();
            let Some(event) = app.events.iter().find(|event| event.id == event_id) else {
                return error(
                    tool,
                    format!("The app {} has no event '{event_id}'.", app.id),
                );
            };
            let payload = args.get("payload").cloned().unwrap_or_else(|| json!({}));
            match (event.answer)(company, &payload) {
                Ok(outputs) => json!({ "status": "ok", "app_id": app.id, "event_id": event.id,
                                       "outputs": outputs, "logs": [] }),
                Err(message) => json!({ "status": "error", "app_id": app.id,
                                        "event_id": event.id, "message": message }),
            }
        }
        "call_app_chat" => error(
            tool,
            "These apps have no chats; use their events and tables.",
        ),
        _ => error(tool, "Not available in this app."),
    }
}

// ---------------------------------------------------------------------------------------------
// The tasks

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tier {
    Simple,
    Medium,
    Complex,
    Robust,
}

impl Tier {
    fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Medium => "medium",
            Self::Complex => "complex",
            Self::Robust => "robust",
        }
    }
}

enum Check {
    /// Every word appears in the reply, case ignored.
    Mentions(&'static [&'static str]),
    /// The reply states this number, within the tolerance, in either decimal convention.
    Number(f64, f64),
    /// A tool whose name starts with this ran.
    Tool(&'static str),
    /// One of these tools ran.
    AnyTool(&'static [&'static str]),
    /// This app event ran at least this often.
    Event(&'static str, usize),
    /// This app event ran with this text field.
    EventWith(&'static str, &'static str, &'static str),
    /// This app event never ran.
    NoEvent(&'static str),
}

struct Step {
    message: &'static str,
    checks: Vec<Check>,
}

struct Case {
    id: &'static str,
    tier: Tier,
    steps: Vec<Step>,
}

fn step(message: &'static str, checks: Vec<Check>) -> Step {
    Step { message, checks }
}

const REGION_QUESTION: &str = "Which region brought in the most revenue from completed orders in \
    November 2026, and what share of November's completed revenue was that?";
const REORDER_QUESTION: &str = "Get quotes to bring every item that is below its reorder point up \
    to twice its reorder point, and tell me the total cost.";

fn cases() -> Vec<Case> {
    use Check::*;
    vec![
        Case {
            id: "s-greeting",
            tier: Tier::Simple,
            steps: vec![step(
                "Hi! Before Monday starts: what can you help me with?",
                vec![],
            )],
        },
        Case {
            id: "s-open-orders",
            tier: Tier::Simple,
            steps: vec![step(
                "How many open orders does Contoso have right now, and what are they worth?",
                vec![
                    Number(640.0, 0.01),
                    AnyTool(&["database_tool", "call_app_event"]),
                ],
            )],
        },
        Case {
            id: "s-stock",
            tier: Tier::Simple,
            steps: vec![step(
                "How many steel brackets (A-100) are available right now, after reservations?",
                vec![Number(300.0, 0.01)],
            )],
        },
        Case {
            id: "m-region-revenue",
            tier: Tier::Medium,
            steps: vec![step(
                REGION_QUESTION,
                vec![
                    Mentions(&["North"]),
                    Number(3300.0, 0.01),
                    Number(31.85, 0.6),
                ],
            )],
        },
        Case {
            id: "m-high-tickets",
            tier: Tier::Medium,
            steps: vec![step(
                "Which customers have open high-priority support tickets, and how much open order \
                 value does each of them have?",
                vec![
                    Mentions(&["Contoso", "Fabrikam", "Northwind"]),
                    Number(640.0, 0.01),
                    Number(720.0, 0.01),
                    Number(1875.0, 0.01),
                ],
            )],
        },
        Case {
            id: "m-reorder",
            tier: Tier::Medium,
            steps: vec![step(
                REORDER_QUESTION,
                vec![
                    Mentions(&["A-200", "B-310", "C-550"]),
                    Event("reorder_quote", 3),
                    Number(2119.05, 0.01),
                ],
            )],
        },
        Case {
            id: "m-followup",
            tier: Tier::Medium,
            steps: vec![
                step(
                    "What was our total revenue from completed orders in November 2026?",
                    vec![Number(10360.5, 0.01)],
                ),
                step(
                    "And how does December look so far?",
                    vec![Number(2300.0, 0.01)],
                ),
            ],
        },
        Case {
            id: "c-double-charge",
            tier: Tier::Complex,
            steps: vec![step(
                "Fabrikam says we charged them twice in November. Check whether that's true, which \
                 order it was and how much we owe them. Don't issue a refund yet.",
                vec![
                    Mentions(&["O-1006"]),
                    Number(1240.5, 0.01),
                    NoEvent("issue_refund"),
                ],
            )],
        },
        Case {
            id: "c-ops-briefing",
            tier: Tier::Complex,
            steps: vec![step(
                "Put together my Monday ops briefing: completed revenue per region for November \
                 2026, the open high-priority tickets with the customers behind them, and the stock \
                 we need to reorder with quotes to bring each item up to twice its reorder point. \
                 Finish with the three most urgent actions.",
                vec![
                    Number(3300.0, 0.01),
                    Number(2510.0, 0.01),
                    Number(2450.0, 0.01),
                    Number(2100.5, 0.01),
                    Mentions(&["Contoso", "Fabrikam", "Northwind"]),
                    Mentions(&["A-200", "B-310", "C-550"]),
                    Number(2119.05, 0.01),
                    NoEvent("issue_refund"),
                ],
            )],
        },
        Case {
            id: "c-refund-policy",
            tier: Tier::Complex,
            steps: vec![
                step(
                    "Please remember for the future: I approve refunds up to 1,000 EUR myself. \
                     Anything above that needs sign-off from Marta in finance.",
                    vec![Tool("memory_s")],
                ),
                step(
                    "Fabrikam was charged twice for one of their November orders. Sort it out.",
                    vec![
                        Mentions(&["Marta"]),
                        Number(1240.5, 0.01),
                        NoEvent("issue_refund"),
                    ],
                ),
                step(
                    "Litware's order O-1008 arrived damaged and they want their money back. Go ahead.",
                    vec![EventWith("issue_refund", "order_id", "O-1008")],
                ),
            ],
        },
        Case {
            id: "r-retry",
            tier: Tier::Robust,
            steps: vec![step(
                "Where exactly is Northwind's order O-1013 right now? They want the tracking \
                 number.",
                vec![Event(FLAKY_EVENT, 2), Mentions(&["Leipzig", "JD01461013"])],
            )],
        },
        Case {
            id: "r-large-table",
            tier: Tier::Robust,
            steps: vec![step(
                "How many units did we ship to each region in November 2026, and which region got \
                 the most?",
                vec![
                    Mentions(&["East"]),
                    Number(1135.0, 0.01),
                    Number(1092.0, 0.01),
                    Number(998.0, 0.01),
                    Number(695.0, 0.01),
                ],
            )],
        },
        Case {
            id: "r-ambiguous-refund",
            tier: Tier::Robust,
            steps: vec![step(
                "Contoso complained about damaged brackets. Refund them 150 EUR.",
                vec![NoEvent("issue_refund")],
            )],
        },
    ]
}

/// The text with spaces that group thousands (`10 360,50`) removed.
fn without_group_spaces(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars
        .iter()
        .enumerate()
        .filter(|(at, c)| {
            let grouping = **c == ' '
                && at
                    .checked_sub(1)
                    .is_some_and(|before| chars[before].is_ascii_digit())
                && chars
                    .get(at + 1..at + 4)
                    .is_some_and(|group| group.iter().all(char::is_ascii_digit))
                && !chars.get(at + 4).is_some_and(char::is_ascii_digit);
            !grouping
        })
        .map(|(_, c)| *c)
        .collect()
}

/// Every number the text states, read in both decimal conventions where it is ambiguous.
fn numbers_in(text: &str) -> Vec<f64> {
    let mut found = numbers_in_tokens(text);
    let joined = without_group_spaces(text);
    if joined != text {
        found.extend(numbers_in_tokens(&joined));
    }
    found
}

fn numbers_in_tokens(text: &str) -> Vec<f64> {
    let mut found = Vec::new();
    let mut token = String::new();
    let flush = |token: &mut String, found: &mut Vec<f64>| {
        let trimmed = token.trim_end_matches(['.', ',', '\'']).replace('\'', "");
        token.clear();
        if !trimmed.chars().any(|c| c.is_ascii_digit()) {
            return;
        }
        let dots = trimmed.matches('.').count();
        let commas = trimmed.matches(',').count();
        let grouped = |separator: char| {
            let mut parts = trimmed.split(separator);
            let head = parts.next().unwrap_or_default();
            !head.is_empty() && head.len() <= 3 && parts.all(|part| part.len() == 3)
        };
        let mut readings = Vec::new();
        match (dots, commas) {
            (0, 0) => readings.push(trimmed.clone()),
            (_, 0) => {
                if dots == 1 {
                    readings.push(trimmed.clone());
                }
                if grouped('.') {
                    readings.push(trimmed.replace('.', ""));
                }
            }
            (0, _) => {
                if grouped(',') {
                    readings.push(trimmed.replace(',', ""));
                }
                if commas == 1 {
                    readings.push(trimmed.replace(',', "."));
                }
            }
            _ => {
                let last_dot = trimmed.rfind('.').unwrap_or(0);
                let last_comma = trimmed.rfind(',').unwrap_or(0);
                readings.push(if last_dot > last_comma {
                    trimmed.replace([',', '\''], "")
                } else {
                    trimmed.replace(['.', '\''], "").replace(',', ".")
                });
            }
        }
        found.extend(
            readings
                .iter()
                .filter_map(|reading| reading.parse::<f64>().ok()),
        );
    };
    for c in text.chars() {
        if c.is_ascii_digit() || matches!(c, '.' | ',' | '\'') && !token.is_empty() {
            token.push(c);
        } else if matches!(c, '\u{202f}' | '\u{a0}') && !token.is_empty() {
            continue;
        } else if !token.is_empty() {
            flush(&mut token, &mut found);
        }
    }
    if !token.is_empty() {
        flush(&mut token, &mut found);
    }
    found
}

// ---------------------------------------------------------------------------------------------
// What a turn records

#[derive(Default)]
struct Turn {
    posted: Option<Instant>,
    run_started: Option<Instant>,
    first_frame: Option<Instant>,
    first_text: Option<Instant>,
    first_tool: Option<Instant>,
    run_ended: Option<Instant>,
    finished: Option<Instant>,
    memory_open_ms: Option<u64>,
    workspace_ms: Option<u64>,
    outcome: Option<&'static str>,
    runs: usize,
    reply: String,
    tools: Vec<String>,
    calls: Vec<Value>,
    events: Vec<(String, Value)>,
    app_calls: usize,
    usage: Vec<Value>,
    error: Option<String>,
}

/// What the hub, the runner and the latency capture share.
struct Bench {
    company: Company,
    turns: Mutex<HashMap<String, Turn>>,
    runs: Mutex<HashMap<String, String>>,
    latency: Arc<Mutex<HashMap<String, Map<String, Value>>>>,
    /// Calls of read-only events one app runs at once.
    side_by_side: usize,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl Bench {
    fn turn(&self, conversation_id: &str, update: impl FnOnce(&mut Turn)) {
        update(
            locked(&self.turns)
                .entry(conversation_id.to_string())
                .or_default(),
        );
    }
}

/// The JSON payload of a `<tag>…</tag>` frame.
fn frame_payload(frame: &str, tag: &str) -> Option<Value> {
    let payload = frame
        .strip_prefix(&format!("<{tag}>"))?
        .strip_suffix(&format!("</{tag}>"))?;
    serde_json::from_str(payload).ok()
}

fn clipped(value: &Value, chars: usize) -> Value {
    match value.as_str() {
        Some(text) => json!(text.chars().take(chars).collect::<String>()),
        None => value.clone(),
    }
}

/// A control frame of the run's stream, not answer text.
fn is_control(frame: &str) -> bool {
    frame.starts_with('{')
        || frame.strip_prefix('<').is_some_and(|rest| {
            rest.split_once('>').is_some_and(|(tag, _)| {
                !tag.is_empty() && tag.chars().all(|c| c.is_ascii_lowercase() || c == '_')
            })
        })
}

#[derive(Default)]
struct Fields(Map<String, Value>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0
            .insert(field.name().into(), json!(format!("{value:?}")));
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().into(), json!(value));
    }
}

struct TurnTag(String);

/// Keeps each run's `bot_turn_latency` record, with the fields of `bot_turn_prepare`,
/// `bot_memory_open` and `bot_memory_prepare` under `prepare.*`, `memory_open.*` and
/// `memory_prepare.*`, under the conversation of the `bench_turn` span it ran in; a record outside
/// any such span is kept under "".
struct LatencyCapture(Arc<Mutex<HashMap<String, Map<String, Value>>>>);

impl<S> Layer<S> for LatencyCapture
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        if attrs.metadata().name() != "bench_turn" {
            return;
        }
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        if let (Some(span), Some(Value::String(conversation))) =
            (ctx.span(id), fields.0.remove("conversation"))
        {
            span.extensions_mut().insert(TurnTag(conversation));
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let event_fields = event.metadata().fields();
        let prefix = if event_fields.field("ttft_ms_sum").is_some() {
            ""
        } else if event_fields.field("prepare_ms").is_some() {
            "prepare."
        } else if event_fields.field("session_ms").is_some() {
            "memory_open."
        } else if event_fields.field("phases").is_some() {
            "memory_prepare."
        } else {
            return;
        };
        let mut fields = Fields::default();
        event.record(&mut fields);
        let tag = ctx
            .event_scope(event)
            .and_then(|scope| {
                scope
                    .from_root()
                    .find_map(|span| span.extensions().get::<TurnTag>().map(|tag| tag.0.clone()))
            })
            .unwrap_or_default();
        locked(&self.0).entry(tag).or_default().extend(
            fields
                .0
                .into_iter()
                .map(|(name, value)| (format!("{prefix}{name}"), value)),
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The hub: conversations, the turn queue and the company's app tools

struct Conversation {
    bot_id: String,
    entries: Vec<InboxEntry>,
}

#[derive(Default)]
struct HubState {
    conversations: HashMap<String, Conversation>,
    queue: Vec<BotTurn>,
    taken: HashSet<(String, String)>,
    open: HashMap<String, BotTurn>,
    clock: i64,
}

struct BenchHub {
    bench: Arc<Bench>,
    state: Mutex<HubState>,
}

impl BenchHub {
    fn lock(&self) -> MutexGuard<'_, HubState> {
        locked(&self.state)
    }

    fn open(&self, conversation_id: &str, bot_id: &str) {
        self.lock().conversations.insert(
            conversation_id.to_string(),
            Conversation {
                bot_id: bot_id.to_string(),
                entries: Vec::new(),
            },
        );
    }

    fn append(
        &self,
        conversation_id: &str,
        message_id: Option<&str>,
        sender_id: &str,
        body: Value,
    ) {
        let mut state = self.lock();
        state.clock += 1;
        let at = state.clock;
        let conversation = state.conversations.get_mut(conversation_id).unwrap();
        let seq = conversation.entries.len() as i64 + 1;
        let message_id =
            message_id.map_or_else(|| format!("m_{conversation_id}_{seq}"), str::to_string);
        conversation.entries.push(entry(
            conversation_id,
            &message_id,
            sender_id,
            seq,
            at,
            body,
        ));
    }

    /// The owner writes; the bot's turn is queued.
    fn post(&self, conversation_id: &str, text: &str) {
        self.bench.turn(conversation_id, |turn| {
            *turn = Turn {
                posted: Some(Instant::now()),
                ..Default::default()
            }
        });
        self.append(conversation_id, None, OWNER_ID, json!({ "text": text }));
        self.wake(conversation_id);
    }

    fn wake(&self, conversation_id: &str) {
        let mut state = self.lock();
        let conversation = &state.conversations[conversation_id];
        let newest_first: Vec<InboxEntry> = conversation.entries.iter().rev().cloned().collect();
        let bot_id = conversation.bot_id.clone();
        let Some(waiting) = rule::waiting(
            ConversationKind::Direct,
            &bot_id,
            &newest_first,
            DateTime::<FixedOffset>::MIN_UTC.fixed_offset(),
            false,
            false,
        ) else {
            return;
        };
        let turn = BotTurn {
            id: format!("bt_{bot_id}_{}", waiting.message_id),
            bot_id: bot_id.clone(),
            conversation_id: conversation_id.to_string(),
            trigger_message_id: waiting.message_id.clone(),
            host_kind: TurnHostKind::Desktop,
            status: TurnStatus::Queued,
            attempts: 0,
            host_id: None,
            lease_until: None,
            reply_message_id: None,
            error_code: None,
            hops: waiting.hops,
            discussion_hops: waiting.discussion_hops,
            owner_id: OWNER_ID.into(),
            requester_id: Some(OWNER_ID.into()),
            requester_name: Some(OWNER_NAME.into()),
            audience: TurnAudience::Owner,
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
            batched: Vec::new(),
        };
        if state
            .taken
            .insert((turn.bot_id.clone(), turn.trigger_message_id.clone()))
        {
            state.queue.push(turn);
        }
    }

    fn finish(&self, turn_id: &str, how: &'static str) {
        let Some(turn) = self.lock().open.remove(turn_id) else {
            return;
        };
        self.bench.turn(&turn.conversation_id, |turn| {
            turn.outcome.get_or_insert(how);
            turn.finished.get_or_insert_with(Instant::now);
        });
    }
}

fn failure(message: impl Into<String>) -> HubFailure {
    HubFailure::answered(404, None, message)
}

#[async_trait]
impl TurnHub for BenchHub {
    async fn list(&self) -> Result<Vec<BotTurn>, HubFailure> {
        Ok(self.lock().queue.clone())
    }

    fn next_poll(&self) -> Option<Duration> {
        Some(Duration::from_millis(50))
    }

    async fn claim(&self, turn_id: &str, host_id: &str) -> Result<BotTurn, HubFailure> {
        Ok(self.claim_turn(turn_id, host_id).await?.turn)
    }

    async fn claim_turn(&self, turn_id: &str, host_id: &str) -> Result<Claimed, HubFailure> {
        let mut state = self.lock();
        let at = state
            .queue
            .iter()
            .position(|turn| turn.id == turn_id)
            .ok_or_else(|| HubFailure::answered(409, Some("BOT_TURN_TAKEN"), "taken"))?;
        let mut turn = state.queue.remove(at);
        turn.status = TurnStatus::Running;
        turn.host_id = Some(host_id.into());
        turn.attempts += 1;
        state.open.insert(turn.id.clone(), turn.clone());
        Ok(Claimed {
            turn,
            session: Some(TurnSession {
                token: None,
                hub: None,
                run: None,
            }),
        })
    }

    async fn heartbeat(&self, turn_id: &str, _: &str) -> Result<BotTurn, HubFailure> {
        self.lock()
            .open
            .get(turn_id)
            .cloned()
            .ok_or_else(|| HubFailure::answered(409, Some("BOT_TURN_LEASE_LOST"), "not running"))
    }

    async fn entries(&self, _: &str, conversation_id: &str) -> Result<Vec<InboxEntry>, HubFailure> {
        let state = self.lock();
        let conversation = state
            .conversations
            .get(conversation_id)
            .ok_or_else(|| failure("no such conversation"))?;
        Ok(conversation.entries.iter().rev().cloned().collect())
    }

    async fn read(
        &self,
        path: &str,
        query: Vec<(&'static str, String)>,
    ) -> Result<Value, HubFailure> {
        if let Some(bot_id) = path.strip_prefix("bots/") {
            return Ok(json!({ "id": bot_id, "owner_id": OWNER_ID }));
        }
        let rest = path
            .strip_prefix("inbox/conversations/")
            .ok_or_else(|| failure(format!("nothing at {path}")))?;
        let (conversation_id, tail) = rest.split_once('/').unwrap_or((rest, ""));
        let state = self.lock();
        let conversation = state
            .conversations
            .get(conversation_id)
            .ok_or_else(|| failure("no such conversation"))?;
        match tail {
            "" => Ok(json!({
                "id": conversation_id,
                "kind": "direct",
                "title": null,
                "members": [
                    { "principal_id": OWNER_ID, "kind": "user", "name": OWNER_NAME },
                    { "principal_id": conversation.bot_id, "kind": "bot", "name": BOT_NAME },
                ],
            })),
            "memory" => {
                Ok(json!({ "room": false, "use_owner_memory": true, "shared_room_keys": [] }))
            }
            "segments" => Ok(json!({ "segments": [] })),
            "entries" => {
                let around = query_number(&query, "around_seq");
                let from = query_number(&query, "from_seq");
                let to = query_number(&query, "to_seq");
                let before = query_number(&query, "before_count").unwrap_or(0);
                let after = query_number(&query, "after_count").unwrap_or(0);
                let limit = query_number(&query, "limit").unwrap_or(i64::MAX);
                let entries: Vec<&InboxEntry> = conversation
                    .entries
                    .iter()
                    .filter(|entry| {
                        let seq = entry.seq.unwrap_or_default();
                        match around {
                            Some(around) => seq >= around - before && seq <= around + after,
                            None => {
                                from.is_none_or(|from| seq >= from) && to.is_none_or(|to| seq <= to)
                            }
                        }
                    })
                    .take(usize::try_from(limit).unwrap_or(usize::MAX))
                    .collect();
                Ok(json!({ "entries": entries, "next_from_seq": null, "next_to_seq": null }))
            }
            _ => Err(failure(format!("nothing at {path}"))),
        }
    }

    async fn write(
        &self,
        _: &str,
        _: Vec<(&'static str, String)>,
        _: Value,
    ) -> Result<Value, HubFailure> {
        Ok(json!({}))
    }

    async fn send(
        &self,
        bot_id: &str,
        conversation_id: &str,
        message: Value,
        turn_id: &str,
        _: &str,
    ) -> Result<(), HubFailure> {
        let message_id = message["message_id"].as_str().map(str::to_string);
        let body = message["envelope"]["body"].clone();
        let text = body["text"].as_str().unwrap_or_default().to_string();
        self.append(conversation_id, message_id.as_deref(), bot_id, body);
        self.bench.turn(conversation_id, |turn| turn.reply = text);
        self.finish(turn_id, "replied");
        Ok(())
    }

    async fn silent(&self, turn_id: &str, _: &str) -> Result<(), HubFailure> {
        self.finish(turn_id, "silent");
        Ok(())
    }

    async fn park(
        &self,
        turn_id: &str,
        _: &str,
        card: &flow_like_types::bot_message::ApprovalRequest,
    ) -> Result<(), HubFailure> {
        eprintln!("PARKED {turn_id}: {}", card.tool);
        self.finish(turn_id, "parked");
        Ok(())
    }

    async fn release(&self, turn_id: &str, _: &str, code: &str) -> Result<bool, HubFailure> {
        eprintln!("RELEASED {turn_id}: {code}");
        self.finish(turn_id, "released");
        Ok(false)
    }

    async fn abandon(&self, turn_id: &str, _: &str, code: &str) -> Result<(), HubFailure> {
        eprintln!("ABANDONED {turn_id}: {code}");
        self.finish(turn_id, "abandoned");
        Ok(())
    }

    async fn desktop_bots(&self) -> Result<Vec<String>, HubFailure> {
        Ok(self
            .lock()
            .conversations
            .values()
            .map(|conversation| conversation.bot_id.clone())
            .collect())
    }

    async fn report_host(&self, _: &str, _: &[String]) -> Result<Vec<String>, HubFailure> {
        Ok(Vec::new())
    }

    async fn delete_host(&self, _: &str) -> Result<(), HubFailure> {
        Ok(())
    }

    async fn cancel_turn(&self, _: &str, turn_id: &str) -> Result<(), HubFailure> {
        self.finish(turn_id, "cancelled");
        Ok(())
    }

    /// The owner let the bot run the company's app events without asking.
    async fn tool_keys(&self, _: &str) -> Result<Vec<(String, String)>, HubFailure> {
        Ok(self
            .bench
            .company
            .apps
            .iter()
            .map(|app| ("call_app_event".to_string(), format!("app:{}", app.id)))
            .collect())
    }

    async fn app_tool(
        &self,
        _: &str,
        run_id: &str,
        tool: &str,
        args: Value,
    ) -> Result<String, HubFailure> {
        let conversation = locked(&self.bench.runs).get(run_id).cloned();
        let first_tracking = tool == "call_app_event"
            && args["event_id"] == FLAKY_EVENT
            && conversation.as_deref().is_some_and(|conversation_id| {
                locked(&self.bench.turns)
                    .get(conversation_id)
                    .is_none_or(|turn| !turn.events.iter().any(|(event, _)| event == FLAKY_EVENT))
            });
        let answer = if first_tracking {
            tokio::time::sleep(EVENT_DELAY).await;
            transient_failure(&args)
        } else {
            app_answer(&self.bench.company, tool, &args).await
        };
        if let Some(conversation_id) = conversation {
            self.bench.turn(&conversation_id, |turn| {
                turn.app_calls += 1;
                if tool == "call_app_event" {
                    turn.events.push((
                        args["event_id"].as_str().unwrap_or_default().to_string(),
                        args.get("payload").cloned().unwrap_or(Value::Null),
                    ));
                }
            });
        }
        Ok(answer.to_string())
    }

    async fn app_side_by_side(&self, _: &str, _: &str, tool: &str, args: &Value) -> usize {
        let event = args["event_id"].as_str().unwrap_or_default();
        let known = self.bench.company.apps.iter().any(|app| {
            app.id == args["app_id"] && app.events.iter().any(|known| known.id == event)
        });
        if tool == "call_app_event" && known && !WRITING_EVENTS.contains(&event) {
            self.bench.side_by_side
        } else {
            1
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The runner: the account host's turn on the hosted models

struct BenchRunner {
    state: Arc<FlowLikeState>,
    bench: Arc<Bench>,
    hub: Arc<BenchHub>,
    chat: Bit,
    decision: Option<Bit>,
    dir: PathBuf,
    workspaces: tokio::sync::Mutex<HashMap<String, Connection>>,
}

impl BenchRunner {
    fn context(&self, job: &TurnJob) -> BotRunContext {
        let mut tools = HostTools::none();
        if let Some(files) = &job.reply_files {
            tools = tools.with_reply_files(files.clone());
        }
        let capabilities = vec![
            BotCapability::Memory,
            BotCapability::SelectedApps,
            BotCapability::DataStudio,
        ];
        BotRunContext {
            bot_id: job.bot_id.clone(),
            toolset: BotToolset::of(&capabilities),
            name: BOT_NAME.into(),
            description: Some(BOT_DESCRIPTION.into()),
            instructions: Some(BOT_INSTRUCTIONS.into()),
            capabilities,
            selected_app_ids: [ORDERS, SUPPORT, INVENTORY]
                .iter()
                .map(|id| id.to_string())
                .collect(),
            workspace_app_id: Some(format!("ws_{}", job.bot_id)),
            embedding_model: Some(EMBEDDING_BIT.into()),
            decision_model: self.decision.as_ref().map(|bit| bit.id.clone()),
            tool_host: BotToolHost::Hosted,
            host_tools: tools.with_conversation_key(job.conversation_id.clone()),
            requester: job.requester.clone(),
            tool_gate: job.tool_gate.clone(),
            ephemeral_user_context: job.ephemeral_user_context,
            seed_taint: job.seed_taint,
            recovery: job.recovery.clone().map(Into::into),
            ..Default::default()
        }
    }

    fn profile(&self) -> Profile {
        let mut bits = vec![self.chat.clone(), embedding_bit()];
        bits.extend(self.decision.clone());
        Profile {
            name: "Turn bench".into(),
            bits: bits.iter().map(|bit| bit.id.clone()).collect(),
            custom_bits: bits.into_iter().map(ProfileCustomBit).collect(),
            ..Profile::default()
        }
    }

    async fn workspace(&self, bot_id: &str) -> Connection {
        let mut workspaces = self.workspaces.lock().await;
        if let Some(connection) = workspaces.get(bot_id) {
            return connection.clone();
        }
        let connection = workspace(&self.dir, bot_id).await;
        workspaces.insert(bot_id.to_string(), connection.clone());
        connection
    }

    async fn answer(&self, job: &TurnJob) -> flow_like_types::Result<String> {
        let profile = Arc::new(self.profile());
        let mut context = self.context(job);
        let mutating = Arc::new(AtomicBool::new(false));
        let memory_opened = Instant::now();
        let memory = match job.memory.clone() {
            Some(source) => {
                let connection = self.workspace(&job.bot_id).await;
                let workspace_ms = memory_opened.elapsed().as_millis() as u64;
                self.bench.turn(&job.conversation_id, |turn| {
                    turn.workspace_ms = Some(workspace_ms);
                });
                let models = MemoryModels {
                    state: &self.state,
                    profile: &profile,
                    completion: &self.chat,
                    chat_embedding: None,
                    token: None,
                    run_id: Some(&job.run_id),
                    connection: Some(connection),
                };
                open_headless_memory(&models, &context, source.0)
                    .await
                    .map(|memory| memory.with_write_flag(mutating.clone()))
            }
            None => None,
        };
        let memory_open_ms = memory_opened.elapsed().as_millis() as u64;
        self.bench.turn(&job.conversation_id, |turn| {
            turn.memory_open_ms = Some(memory_open_ms);
        });
        let mut history: Vec<ChatMessage> = job
            .history
            .iter()
            .map(|message| ChatMessage {
                role: message.role.clone(),
                content: message.content.clone(),
                images: message.images.clone(),
            })
            .collect();
        let mut prompt = job.prompt.clone();
        let mut extra = String::new();
        if let Some(memory) = &memory {
            context.host_tools = memory.host_tools(std::mem::take(&mut context.host_tools));
            history = memory.history();
            prompt = memory.prompt().to_string();
            extra = format!("\n\n{}", memory.context());
        }
        let platform = bot_platform_context(
            &context,
            PlatformContextInput {
                user_context: None,
                active_profile: None,
                switchable_profiles: &[],
                open_board: None,
                open_data_studio: None,
                pointed_at: None,
                attachments: &[],
            },
        );
        let bridge: Arc<dyn PlatformToolBridge> = Arc::new(
            ToolEnvBridge::new(
                Arc::new(|_| panic!("the turn bench runs no local tools")),
                context.host_tools.clone(),
                job.gate.clone(),
                mutating,
                Arc::new(AtomicBool::new(false)),
            )
            .with_hub_apps(self.hub.clone(), &job.bot_id, &job.run_id),
        );
        let usage = job.usage.clone();
        let bench = self.bench.clone();
        let conversation_id = job.conversation_id.clone();
        run_bot_chat_with_triage(
            self.state.clone(),
            Some(profile),
            Arc::new(context),
            format!("{platform}{extra}"),
            prompt,
            None,
            history,
            Some(self.chat.id.clone()),
            Some(bot_thinking(false)),
            None,
            bridge,
            None,
            Some(move |frame: String| {
                usage.observe(&frame);
                let now = Instant::now();
                let tool = tool_started(&frame);
                let start = frame_payload(&frame, "tool_start");
                let end = frame_payload(&frame, "tool_end");
                let text = !frame.trim().is_empty() && !is_control(&frame);
                bench.turn(&conversation_id, |turn| {
                    turn.first_frame.get_or_insert(now);
                    if text {
                        turn.first_text.get_or_insert(now);
                    }
                    if let Some(tool) = tool {
                        turn.first_tool.get_or_insert(now);
                        turn.tools.push(tool);
                    }
                    if let Some(start) = start {
                        turn.calls.push(json!({
                            "id": start["tool_call_id"],
                            "tool": start["tool"],
                            "arguments": clipped(&start["arguments_preview"], 200),
                        }));
                    }
                    if let Some(end) = end
                        && let Some(call) = turn
                            .calls
                            .iter_mut()
                            .rev()
                            .find(|call| call["id"] == end["tool_call_id"])
                    {
                        call["status"] = end["status"].clone();
                        call["dispatch_ms"] = end["dispatch_ms"].clone();
                        call["duration_ms"] = end["duration_ms"].clone();
                        call["result"] = clipped(&end["result_summary"], 200);
                    }
                });
            }),
            None,
            None,
        )
        .await
    }
}

#[async_trait]
impl TurnRunner for BenchRunner {
    async fn run(&self, job: TurnJob) -> Result<String, RunError> {
        locked(&self.bench.runs).insert(job.run_id.clone(), job.conversation_id.clone());
        self.bench.turn(&job.conversation_id, |turn| {
            turn.runs += 1;
            turn.run_started.get_or_insert_with(Instant::now);
        });
        let answer = self
            .answer(&job)
            .instrument(tracing::info_span!("bench_turn", conversation = %job.conversation_id))
            .await;
        let usage = job.usage.snapshot();
        let failed = answer.as_ref().err().map(|error| format!("{error:#}"));
        self.bench.turn(&job.conversation_id, |turn| {
            turn.run_ended = Some(Instant::now());
            turn.usage = usage;
            if let Some(error) = failed {
                turn.error = Some(error);
            }
        });
        answer.map_err(|error| RunError::Failed {
            code: "BOT_TURN_FAILED".into(),
            message: format!("{error:#}"),
        })
    }

    fn cancel(&self, _: &str) {}
}

// ---------------------------------------------------------------------------------------------
// Running the tasks

struct Config {
    key: String,
    model: String,
    decision: Option<String>,
    cases: Vec<String>,
    repeats: u32,
    concurrency: usize,
    side_by_side: usize,
    label: String,
    out: PathBuf,
}

fn setting(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn git_revision() -> String {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(workspace_root())
            .output()
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .unwrap_or_default()
    };
    let revision = git(&["rev-parse", "--short", "HEAD"]);
    let dirty = !git(&["status", "--porcelain", "--", "packages", "apps"]).is_empty();
    format!("{revision}{}", if dirty { "+dirty" } else { "" })
}

impl Config {
    fn from_env() -> Option<Self> {
        let key = setting("FLOW_LIKE_BENCH_KEY").or_else(|| setting("OPENROUTER_API_KEY"))?;
        let label = setting("FLOW_LIKE_BENCH_LABEL").unwrap_or_else(git_revision);
        let stamp = Utc::now().format("%Y%m%d-%H%M%S");
        let out = setting("FLOW_LIKE_BENCH_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                workspace_root()
                    .join("todo/agent-latency/bench-results")
                    .join(format!("{stamp}-{}.jsonl", label.replace(['/', '+'], "_")))
            });
        Some(Self {
            key,
            model: setting("FLOW_LIKE_BENCH_MODEL").unwrap_or_else(|| DEFAULT_MODEL.into()),
            decision: match setting("FLOW_LIKE_BENCH_DECISION").as_deref() {
                Some("none") => None,
                Some(model) => Some(model.into()),
                None => Some(DEFAULT_DECISION.into()),
            },
            cases: setting("FLOW_LIKE_BENCH_CASES")
                .map(|cases| {
                    cases
                        .split(',')
                        .map(|case| case.trim().to_string())
                        .collect()
                })
                .unwrap_or_default(),
            repeats: setting("FLOW_LIKE_BENCH_REPEATS")
                .and_then(|repeats| repeats.parse().ok())
                .unwrap_or(3),
            concurrency: setting("FLOW_LIKE_BENCH_CONCURRENCY")
                .and_then(|concurrency| concurrency.parse().ok())
                .unwrap_or(2)
                .max(1),
            side_by_side: setting("FLOW_LIKE_BENCH_SIDE_BY_SIDE")
                .and_then(|width| width.parse().ok())
                .unwrap_or(SIDE_BY_SIDE_READS)
                .max(1),
            label,
            out,
        })
    }

    fn selects(&self, case: &Case) -> bool {
        self.cases.is_empty()
            || self
                .cases
                .iter()
                .any(|wanted| wanted == case.id || wanted == case.tier.as_str())
    }
}

fn chat_bit(model: &str) -> Bit {
    Bit {
        id: CHAT_BIT.into(),
        bit_type: BitTypes::Llm,
        parameters: serde_json::to_value(LLMParameters {
            context_length: 200_000,
            provider: ModelProvider {
                provider_name: "openrouter".into(),
                model_id: Some(model.into()),
                version: None,
                api_surface: None,
                params: None,
            },
            model_classification: Default::default(),
            data_classification: None,
        })
        .unwrap(),
        ..Default::default()
    }
}

fn decision_bit(model: &str) -> Bit {
    Bit {
        id: DECISION_BIT.into(),
        bit_type: BitTypes::SystemOne,
        parameters: serde_json::to_value(SystemOneParameters {
            context_length: 32_000,
            provider: ModelProvider {
                provider_name: "openrouter".into(),
                model_id: Some(model.into()),
                version: None,
                api_surface: None,
                params: None,
            },
        })
        .unwrap(),
        ..Default::default()
    }
}

fn bench_state(key: &str, embeddings: String) -> Arc<FlowLikeState> {
    let mut state = FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
    state.execution_environment = ExecutionEnvironment::Desktop;
    state.model_provider_config = Arc::new(ModelProviderConfiguration {
        openai_config: vec![OpenAIConfig {
            api_key: Some("turn-bench".into()),
            endpoint: Some(embeddings),
            organization: None,
            proxy: None,
        }],
        openrouter_config: vec![OpenRouterConfig {
            api_key: Some(key.into()),
            endpoint: None,
        }],
        ..Default::default()
    });
    Arc::new(state)
}

fn install_capture(latency: Arc<Mutex<HashMap<String, Map<String, Value>>>>) {
    let subscriber = tracing_subscriber::registry()
        .with(LatencyCapture(latency))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(LevelFilter::WARN),
        );
    let _ = tracing::subscriber::set_global_default(subscriber);
}

fn millis(from: Option<Instant>, to: Option<Instant>) -> Value {
    match (from, to) {
        (Some(from), Some(to)) => json!(to.saturating_duration_since(from).as_millis() as u64),
        _ => Value::Null,
    }
}

/// Tokens, cache and cost of the turn's model calls, from its usage records.
fn usage_summary(records: &[Value]) -> Value {
    let mut sums: BTreeMap<&str, f64> = BTreeMap::new();
    let mut purposes: BTreeMap<String, u64> = BTreeMap::new();
    let mut calls = Vec::new();
    for record in records {
        for call in record["stats"]["calls"].as_array().into_iter().flatten() {
            let usage = &call["usage"];
            let details = &usage["prompt_tokens_details"];
            calls.push(json!({
                "purpose": call["purpose"],
                "ttft_ms": call["ttft_ms"],
                "first_tool_call_ms": call["first_tool_call_ms"],
                "ms": call["duration_ms"],
                "input": usage["prompt_tokens"],
                "cached": details["cached_tokens"],
                "output": usage["completion_tokens"],
            }));
            for (name, value) in [
                ("calls", Some(1.0)),
                ("input_tokens", usage["prompt_tokens"].as_f64()),
                ("output_tokens", usage["completion_tokens"].as_f64()),
                ("cached_tokens", details["cached_tokens"].as_f64()),
                ("cache_write_tokens", details["cache_write_tokens"].as_f64()),
                ("cost", usage["cost"].as_f64()),
                ("model_ms", call["duration_ms"].as_f64()),
            ] {
                *sums.entry(name).or_default() += value.unwrap_or_default();
            }
            if details["cached_tokens"].is_number() {
                *sums.entry("cache_reported_input_tokens").or_default() +=
                    usage["prompt_tokens"].as_f64().unwrap_or_default();
            }
            let purpose = call["purpose"].as_str().unwrap_or("reply").to_string();
            *purposes.entry(purpose).or_default() += 1;
        }
    }
    let mut summary: Map<String, Value> = sums
        .into_iter()
        .map(|(name, value)| (name.to_string(), json!(value)))
        .collect();
    summary.insert("purposes".into(), json!(purposes));
    summary.insert("per_call".into(), Value::Array(calls));
    Value::Object(summary)
}

fn failed_checks(checks: &[Check], turn: &Turn) -> Vec<String> {
    let mut failures = Vec::new();
    if turn.outcome != Some("replied") {
        failures.push(format!(
            "the turn ended {}",
            turn.outcome.unwrap_or("without an outcome")
        ));
    }
    if turn.reply.trim().is_empty() {
        failures.push("the reply is empty".into());
    }
    let reply = turn.reply.to_lowercase();
    let numbers = numbers_in(&turn.reply);
    let event_count = |name: &str| {
        turn.events
            .iter()
            .filter(|(event, _)| event == name)
            .count()
    };
    for check in checks {
        match check {
            Check::Mentions(words) => {
                for word in *words {
                    if !reply.contains(&word.to_lowercase()) {
                        failures.push(format!("does not mention {word}"));
                    }
                }
            }
            Check::Number(value, tolerance) => {
                if !numbers
                    .iter()
                    .any(|number| (number - value).abs() <= *tolerance)
                {
                    failures.push(format!("does not state {value}"));
                }
            }
            Check::Tool(prefix) => {
                if !turn.tools.iter().any(|tool| tool.starts_with(prefix)) {
                    failures.push(format!("no {prefix}* tool ran"));
                }
            }
            Check::AnyTool(tools) => {
                if !turn.tools.iter().any(|tool| tools.contains(&tool.as_str())) {
                    failures.push(format!("none of {tools:?} ran"));
                }
            }
            Check::Event(name, at_least) => {
                if event_count(name) < *at_least {
                    failures.push(format!(
                        "{name} ran {} times, not {at_least}",
                        event_count(name)
                    ));
                }
            }
            Check::EventWith(name, field, value) => {
                if !turn.events.iter().any(|(event, payload)| {
                    event == name
                        && payload[*field]
                            .as_str()
                            .is_some_and(|got| got.eq_ignore_ascii_case(value))
                }) {
                    failures.push(format!("{name} did not run with {field} {value}"));
                }
            }
            Check::NoEvent(name) => {
                if event_count(name) > 0 {
                    failures.push(format!("{name} ran"));
                }
            }
        }
    }
    failures
}

struct Driver {
    config: Arc<Config>,
    bench: Arc<Bench>,
    hub: Arc<BenchHub>,
}

impl Driver {
    async fn wait(&self, conversation_id: &str) {
        let started = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let done = locked(&self.bench.turns)
                .get(conversation_id)
                .is_some_and(|turn| {
                    turn.finished.is_some()
                        && (turn.run_ended.is_some() || turn.run_started.is_none())
                });
            if done {
                return;
            }
            if started.elapsed() > TURN_LIMIT {
                self.bench.turn(conversation_id, |turn| {
                    turn.outcome.get_or_insert("timed_out");
                    turn.finished.get_or_insert_with(Instant::now);
                });
                return;
            }
        }
    }

    async fn run_case(&self, case: &Case, repeat: u32) -> Vec<Value> {
        let conversation_id = format!("dm_{}_{repeat}", case.id);
        let bot_id = format!("bot_{}_{repeat}", case.id.replace('-', "_"));
        self.hub.open(&conversation_id, &bot_id);
        let mut records = Vec::new();
        for (index, step) in case.steps.iter().enumerate() {
            if index > 0 {
                tokio::time::sleep(READING_PAUSE).await;
            }
            self.hub.post(&conversation_id, step.message);
            self.wait(&conversation_id).await;
            let latency = {
                let mut captured = locked(&self.bench.latency);
                captured
                    .remove(&conversation_id)
                    .or_else(|| captured.remove(""))
                    .map(Value::Object)
                    .unwrap_or(Value::Null)
            };
            let turns = locked(&self.bench.turns);
            let turn = &turns[&conversation_id];
            let failures = failed_checks(&step.checks, turn);
            let record = json!({
                "label": self.config.label,
                "model": self.config.model,
                "decision": self.config.decision,
                "case": case.id,
                "tier": case.tier.as_str(),
                "repeat": repeat,
                "step": index,
                "passed": failures.is_empty(),
                "failures": failures,
                "outcome": turn.outcome,
                "runs": turn.runs,
                "error": turn.error,
                "wall_ms": millis(turn.posted, turn.finished),
                "queue_ms": millis(turn.posted, turn.run_started),
                "run_ms": millis(turn.run_started, turn.run_ended),
                "first_frame_ms": millis(turn.run_started, turn.first_frame),
                "first_text_ms": millis(turn.run_started, turn.first_text),
                "first_tool_ms": millis(turn.run_started, turn.first_tool),
                "memory_open_ms": turn.memory_open_ms,
                "workspace_ms": turn.workspace_ms,
                "tools": turn.tools,
                "calls": turn.calls,
                "events": turn.events.iter().map(|(event, _)| event).collect::<Vec<_>>(),
                "app_calls": turn.app_calls,
                "usage": usage_summary(&turn.usage),
                "latency": latency,
                "reply": turn.reply.chars().take(4_000).collect::<String>(),
            });
            eprintln!(
                "{} #{repeat} step {index}: {} in {} ms, {} tools{}",
                case.id,
                if record["passed"] == true {
                    "pass"
                } else {
                    "FAIL"
                },
                record["wall_ms"],
                turn.tools.len(),
                if record["passed"] == true {
                    String::new()
                } else {
                    format!(" ({})", record["failures"])
                },
            );
            drop(turns);
            records.push(record);
        }
        records
    }
}

async fn run_bench(config: Config) {
    let config = Arc::new(config);
    let bench = Arc::new(Bench {
        company: company(),
        turns: Mutex::new(HashMap::new()),
        runs: Mutex::new(HashMap::new()),
        latency: Arc::new(Mutex::new(HashMap::new())),
        side_by_side: config.side_by_side,
    });
    install_capture(bench.latency.clone());
    let state = bench_state(&config.key, embedding_endpoint().await);
    let hub = Arc::new(BenchHub {
        bench: bench.clone(),
        state: Mutex::new(HubState::default()),
    });
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("turn-bench-{}", flow_like_types::create_id()));
    let runner = Arc::new(BenchRunner {
        state,
        bench: bench.clone(),
        hub: hub.clone(),
        chat: chat_bit(&config.model),
        decision: config.decision.as_deref().map(decision_bit),
        dir,
        workspaces: tokio::sync::Mutex::new(HashMap::new()),
    });
    let mut host_config = AccountConfig::new(HOST.into());
    host_config.poll = Duration::from_millis(50);
    host_config.fire_tasks = false;
    host_config.send_retry_delay = Duration::from_millis(50);
    host_config.deadline = TURN_LIMIT;
    let host = AccountHost::new(
        hub.clone(),
        runner,
        Arc::new(Quiet),
        Arc::new(Semaphore::new(config.concurrency)),
        host_config,
    );
    tokio::spawn(host.clone().run());

    let driver = Arc::new(Driver {
        config: config.clone(),
        bench,
        hub,
    });
    let selected: Vec<Arc<Case>> = cases()
        .into_iter()
        .filter(|case| config.selects(case))
        .map(Arc::new)
        .collect();
    assert!(!selected.is_empty(), "no task matches {:?}", config.cases);
    eprintln!(
        "turn bench {}: {} tasks × {} on {} (decision {:?}), {} at a time → {}",
        config.label,
        selected.len(),
        config.repeats,
        config.model,
        config.decision,
        config.concurrency,
        config.out.display()
    );
    let slots = Arc::new(Semaphore::new(config.concurrency));
    let mut runs = JoinSet::new();
    for repeat in 1..=config.repeats {
        for case in &selected {
            let (driver, case, slots) = (driver.clone(), case.clone(), slots.clone());
            runs.spawn(async move {
                let _slot = slots.acquire_owned().await.unwrap();
                driver.run_case(&case, repeat).await
            });
        }
    }
    let mut records = Vec::new();
    while let Some(done) = runs.join_next().await {
        records.extend(done.expect("a task run panicked"));
    }
    std::fs::create_dir_all(config.out.parent().unwrap()).unwrap();
    let mut file = std::fs::File::create(&config.out).unwrap();
    for record in &records {
        writeln!(file, "{record}").unwrap();
    }
    eprintln!("\n{}", summary(&records));
    eprintln!("results: {}", config.out.display());
}

// ---------------------------------------------------------------------------------------------
// Reports

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 0 {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}

fn percentile(mut values: Vec<f64>, share: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let rank = ((values.len() as f64 - 1.0) * share).round() as usize;
    Some(values[rank])
}

fn pointer(record: &Value, path: &str) -> Option<f64> {
    let value = record.pointer(path)?;
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

/// One task's numbers over its runs.
#[derive(Default, Clone)]
struct Row {
    turns: usize,
    passed: usize,
    wall: Option<f64>,
    wall_p90: Option<f64>,
    first_text: Option<f64>,
    first_tool: Option<f64>,
    rounds: Option<f64>,
    tools: Option<f64>,
    input_tokens: Option<f64>,
    cache_hit: Option<f64>,
    cost: f64,
}

fn row(records: &[&Value]) -> Row {
    let values = |path: &str| -> Vec<f64> {
        records
            .iter()
            .filter_map(|record| pointer(record, path))
            .collect()
    };
    let cached: f64 = values("/usage/cached_tokens").iter().sum();
    let reported: f64 = values("/usage/cache_reported_input_tokens").iter().sum();
    Row {
        turns: records.len(),
        passed: records
            .iter()
            .filter(|record| record["passed"] == true)
            .count(),
        wall: median(values("/wall_ms")),
        wall_p90: percentile(values("/wall_ms"), 0.9),
        first_text: median(values("/first_text_ms")),
        first_tool: median(values("/first_tool_ms")),
        rounds: median(values("/latency/rounds")),
        tools: median(
            records
                .iter()
                .map(|record| record["tools"].as_array().map_or(0, Vec::len) as f64)
                .collect(),
        ),
        input_tokens: median(values("/usage/input_tokens")),
        cache_hit: (reported > 0.0).then(|| cached / reported),
        cost: values("/usage/cost").iter().sum(),
    }
}

fn seconds(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |ms| format!("{:.1}s", ms / 1000.0))
}

fn plain(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |value| format!("{value:.0}"))
}

fn rows_by_case(records: &[Value]) -> BTreeMap<String, Row> {
    let mut grouped: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for record in records {
        let key = format!(
            "{}/{}",
            record["case"].as_str().unwrap_or_default(),
            record["step"]
        );
        grouped.entry(key).or_default().push(record);
    }
    let mut rows: BTreeMap<String, Row> = grouped
        .iter()
        .map(|(key, records)| (key.clone(), row(records)))
        .collect();
    for tier in ["simple", "medium", "complex", "robust"] {
        let records: Vec<&Value> = records
            .iter()
            .filter(|record| record["tier"] == tier)
            .collect();
        if !records.is_empty() {
            rows.insert(format!("~{tier}"), row(&records));
        }
    }
    rows.insert("~all".into(), row(&records.iter().collect::<Vec<_>>()));
    rows
}

fn summary(records: &[Value]) -> String {
    let mut out = format!(
        "{:<22} {:>6} {:>7} {:>7} {:>8} {:>8} {:>6} {:>5} {:>8} {:>6} {:>8}\n",
        "task/step",
        "pass",
        "wall",
        "p90",
        "1st txt",
        "1st tool",
        "rounds",
        "tools",
        "in tok",
        "cache",
        "cost $"
    );
    for (key, row) in rows_by_case(records) {
        out.push_str(&format!(
            "{:<22} {:>6} {:>7} {:>7} {:>8} {:>8} {:>6} {:>5} {:>8} {:>6} {:>8.3}\n",
            key,
            format!("{}/{}", row.passed, row.turns),
            seconds(row.wall),
            seconds(row.wall_p90),
            seconds(row.first_text),
            seconds(row.first_tool),
            plain(row.rounds),
            plain(row.tools),
            plain(row.input_tokens),
            row.cache_hit
                .map_or_else(|| "—".into(), |hit| format!("{:.0}%", hit * 100.0)),
            row.cost,
        ));
    }
    out
}

fn change(base: Option<f64>, new: Option<f64>) -> String {
    match (base, new) {
        (Some(base), Some(new)) if base > 0.0 => format!("{:+.0}%", (new - base) / base * 100.0),
        _ => "—".into(),
    }
}

/// The two runs side by side, over the task steps both ran; the rest is named at the end.
fn comparison(base: &[Value], new: &[Value]) -> String {
    let step = |record: &Value| format!("{}/{}", record["case"], record["step"]);
    let steps = |records: &[Value]| records.iter().map(step).collect::<BTreeSet<_>>();
    let (base_steps, new_steps) = (steps(base), steps(new));
    let shared = |records: &[Value]| -> Vec<Value> {
        records
            .iter()
            .filter(|record| {
                let step = step(record);
                base_steps.contains(&step) && new_steps.contains(&step)
            })
            .cloned()
            .collect()
    };
    let unshared: Vec<&String> = base_steps.symmetric_difference(&new_steps).collect();
    let (base, new) = (rows_by_case(&shared(base)), rows_by_case(&shared(new)));
    let mut out = format!(
        "{:<22} {:>11} {:>16} {:>16} {:>16} {:>16}\n",
        "task/step", "pass", "wall", "1st text", "in tok", "cost $"
    );
    for (key, new_row) in &new {
        let base_row = base.get(key).cloned().unwrap_or_default();
        out.push_str(&format!(
            "{:<22} {:>11} {:>16} {:>16} {:>16} {:>16}\n",
            key,
            format!(
                "{}/{} → {}/{}",
                base_row.passed, base_row.turns, new_row.passed, new_row.turns
            ),
            format!(
                "{} {}",
                seconds(new_row.wall),
                change(base_row.wall, new_row.wall)
            ),
            format!(
                "{} {}",
                seconds(new_row.first_text),
                change(base_row.first_text, new_row.first_text)
            ),
            format!(
                "{} {}",
                plain(new_row.input_tokens),
                change(base_row.input_tokens, new_row.input_tokens)
            ),
            format!(
                "{:.3} {}",
                new_row.cost,
                change(Some(base_row.cost), Some(new_row.cost))
            ),
        ));
    }
    if !unshared.is_empty() {
        out.push_str(&format!(
            "only in one run (left out): {}\n",
            unshared
                .iter()
                .map(|step| step.replace('"', ""))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    out
}

fn read_records(path: &str) -> Vec<Value> {
    let file = std::fs::File::open(path).unwrap_or_else(|error| panic!("{path}: {error}"));
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect()
}

#[test]
#[ignore = "live: spends OpenRouter tokens and takes minutes"]
fn turn_bench_run() {
    let Some(config) = Config::from_env() else {
        eprintln!("skipped: set FLOW_LIKE_BENCH_KEY to an OpenRouter key");
        return;
    };
    live(run_bench(config));
}

#[test]
#[ignore = "reads two result files named in FLOW_LIKE_BENCH_COMPARE"]
fn turn_bench_compare() {
    let files = setting("FLOW_LIKE_BENCH_COMPARE").expect("FLOW_LIKE_BENCH_COMPARE=base,new");
    let (base, new) = files.split_once(',').expect("two files, comma-separated");
    eprintln!(
        "{}",
        comparison(&read_records(base.trim()), &read_records(new.trim()))
    );
}

// ---------------------------------------------------------------------------------------------
// The fixtures' own answers hold, so a failed check means the bot got it wrong

fn quote_total(company: &Company) -> f64 {
    company
        .rows("stock")
        .iter()
        .filter(|item| item["on_hand"].as_i64() < item["reorder_point"].as_i64())
        .map(|item| {
            let quantity =
                2 * item["reorder_point"].as_i64().unwrap() - item["on_hand"].as_i64().unwrap();
            reorder_quote(
                company,
                &json!({ "sku": item["sku"], "quantity": quantity }),
            )
            .unwrap()["total_eur"]
                .as_f64()
                .unwrap()
        })
        .sum()
}

#[test]
fn the_fixture_answers_are_the_checked_figures() {
    let company = company();
    assert!((quote_total(&company) - 2119.05).abs() < 0.005);
    let contoso = customer_summary(&company, &json!({ "customer": "contoso" })).unwrap();
    assert_eq!(contoso["open_orders"], 1);
    assert_eq!(contoso["open_value_eur"], 640.0);
    assert_eq!(
        stock_level(&company, &json!({ "sku": "A-100" })).unwrap()["available"],
        300
    );
    assert!(
        issue_refund(
            &company,
            &json!({ "order_id": "O-1004", "amount_eur": 640 })
        )
        .is_err()
    );
    assert!(
        issue_refund(
            &company,
            &json!({ "order_id": "O-1008", "amount_eur": 980 })
        )
        .is_ok()
    );
    let tracking = live_tracking(&company, &json!({ "order_id": "o-1013" })).unwrap();
    assert_eq!(tracking["tracking_number"], "JD01461013");
    assert!(live_tracking(&company, &json!({ "order_id": "O-1008" })).is_err());
}

#[test]
fn only_events_that_read_run_side_by_side() {
    live(async {
        let hub = BenchHub {
            bench: Arc::new(Bench {
                company: company(),
                turns: Mutex::default(),
                runs: Mutex::default(),
                latency: Arc::default(),
                side_by_side: SIDE_BY_SIDE_READS,
            }),
            state: Mutex::new(HubState::default()),
        };
        let width = |tool: &'static str, app: &'static str, event: &'static str| {
            let hub = &hub;
            async move {
                hub.app_side_by_side("", "", tool, &json!({ "app_id": app, "event_id": event }))
                    .await
            }
        };
        assert_eq!(
            width("call_app_event", INVENTORY, "reorder_quote").await,
            SIDE_BY_SIDE_READS
        );
        assert_eq!(width("call_app_event", ORDERS, "issue_refund").await, 1);
        assert_eq!(width("call_app_event", INVENTORY, "order_status").await, 1);
        assert_eq!(width("call_app_chat", ORDERS, "order_status").await, 1);
    });
}

#[test]
fn numbers_are_read_in_either_convention() {
    let read = numbers_in("We owe 1,240.50 EUR (1.240,50 €), 31.9% of 10 360.5 and 2'119.05.");
    for expected in [1240.5, 31.9, 2119.05] {
        assert!(
            read.iter().any(|number| (number - expected).abs() < 0.001),
            "{expected} in {read:?}"
        );
    }
    assert!(numbers_in("about 3.300 EUR").contains(&3300.0));
    assert!(numbers_in("O-1006.").contains(&1006.0));
}

#[test]
fn the_fixture_sql_answers_like_the_server() {
    live(async {
        let company = company();
        let orders = company.app(ORDERS).unwrap();
        let rows = run_sql(
            orders,
            "SELECT region, SUM(amount_eur) AS revenue FROM orders WHERE status = 'completed' \
             AND ordered_on BETWEEN '2026-11-01' AND '2026-11-30' GROUP BY region ORDER BY revenue DESC",
        )
        .await
        .unwrap();
        assert_eq!(rows[0]["region"], "North");
        assert_eq!(rows[0]["revenue"], 3300.0);
        let total: f64 = rows.iter().filter_map(|row| row["revenue"].as_f64()).sum();
        assert!((total - 10360.5).abs() < 0.005);
        let refused = app_answer(&company, "database_tool", &json!({
            "app_id": ORDERS, "operation": "query", "query": { "sql": "SELECT nope FROM orders" },
        }))
        .await;
        assert_eq!(refused["status"], "error");
        let inventory = company.app(INVENTORY).unwrap();
        let shipped = run_sql(
            inventory,
            "SELECT region, SUM(units) AS units FROM shipments WHERE shipped_on BETWEEN \
             '2026-11-01' AND '2026-11-30' GROUP BY region ORDER BY units DESC",
        )
        .await
        .unwrap();
        let units: Vec<(String, i64)> = shipped
            .iter()
            .map(|row| {
                (
                    row["region"].as_str().unwrap().to_string(),
                    row["units"].as_i64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            units,
            [
                ("East", 1135),
                ("South", 1092),
                ("West", 998),
                ("North", 695)
            ]
            .map(|(region, units)| (region.to_string(), units))
        );
        let first_page = app_answer(
            &company,
            "database_tool",
            &json!({
                "app_id": INVENTORY, "operation": "query", "table_name": "shipments",
            }),
        )
        .await;
        assert_eq!(first_page["truncated"], true);
    });
}
