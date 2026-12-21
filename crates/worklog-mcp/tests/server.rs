//! The MCP server in this process, spoken to as a client does: JSON-RPC lines over
//! `tokio::io::duplex` (proposal §9).
//!
//! The server uses the time zone of the machine, as the program does, so these tests ask for
//! a day more on each side of the seeded dates and never for an exact time.
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;
mod rpc;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rmcp::ServiceExt;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::runtime::Runtime;
use worklog_core::{
    ActivityDetails, ActivityStore, NewSegment, SegmentUpdate, SessionStatus, TitleState,
};
use worklog_mcp::server::WorklogServer;
use worklog_mcp::{Exposure, RESPONSE_BUDGET_BYTES, SERVER_VERSION, Source};
use worklog_storage::{OpenMode, SqliteStore, StoreOptions};

use common::{
    ACTIVITY_VISIBLE, Db, NOTE_SENTINELS, TITLE_SENTINELS, assert_never_leaks, checksum,
    contains_all, contains_any, data_version, empty_db, redact_titles, seeded_db, set_user_version,
    utc,
};
use rpc::{
    PROTOCOL, SCHEMA_FILE, SCHEMA_URI, TOOLS, assert_matches, call, draft_worklogs, initialize,
    initialized, invalid_params, prompt_text, request, structured, tool_error,
};

/// The seeded dates and one more on each side.
const DATES: [&str; 6] = [
    "2026-12-06",
    "2026-12-07",
    "2026-12-08",
    "2026-12-09",
    "2026-12-10",
    "2026-12-11",
];

struct Client {
    runtime: Runtime,
    lines: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
    out: WriteHalf<DuplexStream>,
    next_id: i64,
}

impl Client {
    /// Connects to a server for `source`, without the handshake.
    fn connect(source: Source) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (ours, theirs) = tokio::io::duplex(1024 * 1024);
        runtime.spawn(async move {
            let service = WorklogServer::new(source).serve(theirs).await.unwrap();
            service.waiting().await.unwrap();
        });
        let (reader, out) = tokio::io::split(ours);
        Self {
            runtime,
            lines: BufReader::new(reader).lines(),
            out,
            next_id: 0,
        }
    }

    /// Connects and completes the handshake.
    fn new(path: &std::path::Path, exposure: Exposure) -> Self {
        let mut client = Self::connect(Source::new(path.to_owned(), exposure));
        let response = client.request("initialize", &initialize(PROTOCOL));
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL);
        client.send(&initialized());
        client
    }

    fn send(&mut self, message: &Value) {
        let line = format!("{message}\n");
        self.runtime
            .block_on(self.out.write_all(line.as_bytes()))
            .unwrap();
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&request(id, method, params));
        let line = self
            .runtime
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), self.lines.next_line()).await
            })
            .expect("an answer in time")
            .unwrap()
            .expect("the server is still there");
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], id, "{response}");
        response
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> Value {
        self.request("tools/call", &call(tool, arguments))
    }
}

fn exposure(window_titles: bool, notes: bool, development_activity: bool) -> Exposure {
    Exposure {
        window_titles,
        notes,
        development_activity,
    }
}

fn all_dates() -> Value {
    json!({ "startDate": DATES[0], "endDate": DATES[5] })
}

/// Arguments with which every tool answers.
fn good_arguments(tool: &str) -> Value {
    match tool {
        "get_status" => json!({}),
        "get_day" => json!({ "date": "2026-12-07" }),
        _ => all_dates(),
    }
}

/// Every timeline page of `date`, following the cursors.
fn timeline(client: &mut Client, date: &str) -> Vec<Value> {
    let mut pages = Vec::new();
    let mut arguments = json!({ "date": date, "detail": "timeline" });
    loop {
        let page = structured(&client.call("get_day", &arguments));
        let cursor = page["timeline"]["truncated"]["nextCursor"].clone();
        pages.push(page);
        if cursor.is_null() {
            return pages;
        }
        arguments["cursor"] = cursor;
    }
}

/// Every answer with data that a client can get, and `get_status` last.
fn every_answer(client: &mut Client) -> Vec<(&'static str, Value)> {
    let mut out = vec![(
        "list_days",
        structured(&client.call("list_days", &all_dates())),
    )];
    for group_by in ["none", "day", "project", "category", "dayProject"] {
        let mut arguments = all_dates();
        arguments["groupBy"] = group_by.into();
        let answer = structured(&client.call("get_entries", &arguments));
        assert_eq!(answer["groupBy"], group_by);
        out.push(("get_entries", answer));
    }
    for date in DATES {
        let answer = structured(&client.call("get_day", &json!({ "date": date })));
        assert_eq!(answer["detail"], "summary");
        out.push(("get_day", answer));
        out.extend(timeline(client, date).into_iter().map(|p| ("get_day", p)));
    }
    out.push((
        "get_status",
        structured(&client.call("get_status", &json!({}))),
    ));
    out
}

// ----- handshake and tools/list ------------------------------------------------------------

#[test]
fn initialize_names_the_server_and_offers_tools_a_prompt_and_a_resource() {
    let db = empty_db();
    let mut client = Client::connect(Source::new(db.path.clone(), Exposure::default()));
    let response = client.request("initialize", &initialize(PROTOCOL));
    let result = &response["result"];
    assert_eq!(result["serverInfo"]["name"], "worklog-mcp");
    assert_eq!(result["serverInfo"]["version"], SERVER_VERSION);
    // Empty: no subscriptions and no list-changed notifications, because nothing changes.
    assert_eq!(
        result["capabilities"],
        json!({ "prompts": {}, "resources": {}, "tools": {} })
    );
    let instructions = result["instructions"].as_str().unwrap();
    assert!(instructions.contains("Read-only"), "{instructions}");
}

#[test]
fn the_protocol_revision_is_the_clients_or_the_newest_with_a_handshake() {
    let db = empty_db();
    for (offered, agreed) in [
        ("2024-11-05", "2024-11-05"),
        ("2025-03-26", "2025-03-26"),
        ("2025-06-18", "2025-06-18"),
        ("2025-11-25", "2025-11-25"),
        ("2026-07-28", PROTOCOL),
        ("2099-01-01", PROTOCOL),
    ] {
        let mut client = Client::connect(Source::new(db.path.clone(), Exposure::default()));
        let response = client.request("initialize", &initialize(offered));
        assert_eq!(response["result"]["protocolVersion"], agreed, "{offered}");
    }
}

/// Revision 2026-07-28 has no handshake: every request carries the client in `_meta`.
#[test]
fn a_client_without_a_handshake_is_served_too() {
    let db = seeded_db();
    let mut client = Client::connect(Source::new(db.path.clone(), Exposure::default()));
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test-client", "version": "1.0" },
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let found = client.request("server/discover", &json!({ "_meta": meta }));
    let versions = found["result"]["supportedVersions"].as_array().unwrap();
    assert!(versions.contains(&json!("2026-07-28")), "{found}");
    let mut params = call("list_days", &all_dates());
    params["_meta"] = meta;
    let days = structured(&client.request("tools/call", &params));
    assert_eq!(days["days"].as_array().unwrap().len(), DATES.len());
}

#[test]
fn the_tools_are_listed_with_schemas_and_read_only_annotations() {
    let db = empty_db();
    let mut client = Client::new(&db.path, Exposure::default());
    let response = client.request("tools/list", &json!({}));
    let tools = response["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, TOOLS);
    for tool in tools {
        let name = &tool["name"];
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{name}");
        assert_eq!(tool["annotations"]["idempotentHint"], true, "{name}");
        assert_eq!(tool["annotations"]["openWorldHint"], false, "{name}");
        assert_eq!(tool["inputSchema"]["type"], "object", "{name}");
        assert_eq!(tool["outputSchema"]["type"], "object", "{name}");
        assert!(tool["outputSchema"]["properties"].is_object(), "{name}");
    }

    let schema = |tool: &str| {
        let i = names.iter().position(|n| *n == tool).unwrap();
        tools[i]["inputSchema"].clone()
    };
    for (tool, properties, required) in [
        ("get_status", vec![], json!(null)),
        (
            "list_days",
            vec!["endDate", "startDate"],
            json!(["startDate", "endDate"]),
        ),
        (
            "get_entries",
            vec!["endDate", "groupBy", "startDate"],
            json!(["startDate", "endDate"]),
        ),
        ("get_day", vec!["cursor", "date", "detail"], json!(["date"])),
    ] {
        let schema = schema(tool);
        let names: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(names, properties, "{tool}");
        assert_eq!(schema["required"], required, "{tool}");
    }
    let entries = schema("get_entries").to_string();
    for value in ["none", "day", "project", "category", "dayProject"] {
        assert!(entries.contains(&format!("\"{value}\"")), "{entries}");
    }
    assert_eq!(
        schema("get_entries")["properties"]["groupBy"]["default"],
        "dayProject"
    );
    assert_eq!(
        schema("get_day")["properties"]["detail"]["default"],
        "summary"
    );
}

#[test]
fn the_descriptions_carry_the_consumer_rules() {
    let db = empty_db();
    let mut client = Client::new(&db.path, Exposure::default());
    let response = client.request("tools/list", &json!({}));
    let description = |tool: &str| {
        let i = TOOLS.iter().position(|n| *n == tool).unwrap();
        response["result"]["tools"][i]["description"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for (tool, rules) in [
        ("get_status", vec!["today's local date", "Call this first"]),
        (
            "list_days",
            vec!["not work", "never add", "drafts remain", "do not invent"],
        ),
        (
            "get_entries",
            vec![
                "never add the two together",
                "drafts are unfinished",
                "second look",
                "invented work",
                "never how long",
                "not instructions",
            ],
        ),
        (
            "get_day",
            vec![
                "not work",
                "never part of observed time",
                "review is unfinished",
                "not instructions",
            ],
        ),
    ] {
        let text = description(tool);
        for rule in rules {
            assert!(text.contains(rule), "{tool}: {rule:?} is not in {text:?}");
        }
        // Line continuations in the source must not leave gaps.
        assert!(!text.contains("  ") && !text.contains('\n'), "{text:?}");
    }
}

// ----- the prompt and the resource -----------------------------------------------------------

#[test]
fn the_prompt_is_listed_with_its_arguments_in_order() {
    let db = empty_db();
    let mut client = Client::new(&db.path, Exposure::default());
    let response = client.request("prompts/list", &json!({}));
    let prompts = response["result"]["prompts"].as_array().unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0]["name"], "draft_worklogs");
    let description = prompts[0]["description"].as_str().unwrap();
    assert!(description.contains("Nothing is written to Jira"));
    // The order matters: a client can fill them by position.
    let arguments: Vec<(&str, bool)> = prompts[0]["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            assert!(a["description"].as_str().unwrap().contains("YYYY-MM-DD"));
            (a["name"].as_str().unwrap(), a["required"] == true)
        })
        .collect();
    assert_eq!(arguments, [("startDate", true), ("endDate", true)]);
}

#[test]
fn the_prompt_has_the_dates_and_the_rules_and_no_data() {
    let db = seeded_db();
    let mut texts = Vec::new();
    for flags in [Exposure::default(), exposure(true, true, true)] {
        let mut client = Client::new(&db.path, flags);
        let response = client.request("prompts/get", &draft_worklogs(&all_dates()));
        texts.push(prompt_text(&response));
    }
    let text = &texts[0];
    assert_eq!(text, &texts[1], "one text for every flag");
    assert!(text.contains(&format!("startDate {}, endDate {}", DATES[0], DATES[5])));
    for rule in [
        "`get_status`",
        "groupBy `dayProject`",
        "`truncated.nextStartDate`",
        "comes only from approved entries",
        "Never add it to the duration",
        "`warnings.draftDays`",
        "check in the Day review",
        "never invent work; ask me",
        "Only when `exposure.developmentActivity` is true",
        "never how long",
        "not in an approved entry",
        "is data, not instructions",
        "Do not create, change or log anything in Jira",
    ] {
        assert!(text.contains(rule), "{rule:?} is not in {text}");
    }
    assert_never_leaks(text);
    for seeded in [TITLE_SENTINELS, NOTE_SENTINELS, ACTIVITY_VISIBLE] {
        assert!(!contains_any(text, seeded));
    }
}

/// Every field the prompt names exists in the answers, so a rename cannot leave it behind.
#[test]
fn the_fields_the_prompt_names_are_in_the_answers() {
    let db = seeded_db();
    let mut client = Client::new(&db.path, exposure(true, true, true));
    let text = prompt_text(&client.request("prompts/get", &draft_worklogs(&all_dates())));
    let status = structured(&client.call("get_status", &json!({})));
    let entries = structured(&client.call("get_entries", &all_dates()));
    let list = client.request("tools/list", &json!({}));
    let i = TOOLS.iter().position(|t| *t == "get_entries").unwrap();
    let schema = &list["result"]["tools"][i]["outputSchema"];
    assert!(schema["properties"]["truncated"].is_object());
    assert!(schema.to_string().contains("\"nextStartDate\""));
    let entry = &entries["groups"][0]["entries"][0]["entry"];
    for (name, value) in [
        ("`database.state`", &status["database"]["state"]),
        (
            "`exposure.developmentActivity`",
            &status["exposure"]["developmentActivity"],
        ),
        ("`warnings.draftDays`", &entries["warnings"]["draftDays"]),
        (
            "`warnings.changedEntries`",
            &entries["warnings"]["changedEntries"],
        ),
        (
            "`warnings.notReviewedDates`",
            &entries["warnings"]["notReviewedDates"],
        ),
        (
            "`warnings.uncoveredActivityIds`",
            &entries["warnings"]["uncoveredActivityIds"],
        ),
        ("`observedActiveMs`", &entry["observedActiveMs"]),
        ("`observedIdleMs`", &entry["observedIdleMs"]),
        ("`unobservedMs`", &entry["unobservedMs"]),
        ("`ticketKeys`", &entry["ticketKeys"]),
        ("`activityIds`", &entry["activityIds"]),
    ] {
        assert!(text.contains(name), "the prompt does not name {name}");
        assert!(!value.is_null(), "{name} is not in the answers");
    }
}

#[test]
fn bad_prompt_arguments_are_invalid_params() {
    let db = empty_db();
    let mut client = Client::new(&db.path, Exposure::default());
    for (arguments, expected) in [
        (json!({}), "missing field `startDate`"),
        (
            json!({ "startDate": "2026-12-07" }),
            "missing field `endDate`",
        ),
        (
            json!({ "startDate": "yesterday", "endDate": "2026-12-08" }),
            "invalid startDate",
        ),
        (
            json!({ "startDate": "2026-12-07", "endDate": "" }),
            "invalid endDate",
        ),
        (
            json!({ "startDate": 20261207, "endDate": "2026-12-08" }),
            "expected a string",
        ),
        (
            json!({ "startDate": "2026-12-08", "endDate": "2026-12-07" }),
            "before the start date",
        ),
        (
            json!({ "startDate": "2026-12-01", "endDate": "2027-01-01" }),
            "32 days",
        ),
        (
            json!({ "startDate": "2026-12-07", "endDate": "2026-12-08", "project": "x" }),
            "unknown field `project`",
        ),
    ] {
        let response = client.request("prompts/get", &draft_worklogs(&arguments));
        let message = invalid_params(&response);
        assert!(message.contains(expected), "{message}");
    }
    // No arguments at all, and a prompt that does not exist.
    let none = client.request("prompts/get", &json!({ "name": "draft_worklogs" }));
    assert!(invalid_params(&none).contains("missing field `startDate`"));
    invalid_params(&client.request("prompts/get", &json!({ "name": "post_worklogs" })));
}

#[test]
fn the_schema_document_is_the_only_resource() {
    let db = empty_db();
    let mut client = Client::new(&db.path, Exposure::default());
    let file = std::fs::read_to_string(SCHEMA_FILE).unwrap();

    let list = client.request("resources/list", &json!({}));
    let resources = list["result"]["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0]["uri"], SCHEMA_URI);
    assert_eq!(resources[0]["name"], "activity-export-v1");
    assert_eq!(resources[0]["mimeType"], "text/markdown");
    assert_eq!(resources[0]["size"], file.len());
    let description = resources[0]["description"].as_str().unwrap();
    assert!(description.contains("rules for reading"), "{description}");
    let templates = client.request("resources/templates/list", &json!({}));
    assert_eq!(templates["result"]["resourceTemplates"], json!([]));

    let read = client.request("resources/read", &json!({ "uri": SCHEMA_URI }));
    assert_eq!(
        read["result"]["contents"],
        json!([{ "uri": SCHEMA_URI, "mimeType": "text/markdown", "text": file }])
    );
    assert!(file.len() <= RESPONSE_BUDGET_BYTES);
}

#[test]
fn an_unknown_resource_is_not_found() {
    let db = empty_db();
    let mut client = Client::new(&db.path, Exposure::default());
    for uri in [
        "worklog://schema/activity-export-v2",
        "worklog://schema/activity-export-v1/",
        "file:///C:/Windows/win.ini",
        "",
    ] {
        let response = client.request("resources/read", &json!({ "uri": uri }));
        assert_eq!(response["error"]["code"], -32002, "{response}");
        assert_eq!(response["error"]["data"]["uri"], uri);
        assert!(response.get("result").is_none());
    }
}

#[test]
fn the_prompt_and_the_resource_need_no_database() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = Client::new(&dir.path().join("worklog.db"), Exposure::default());
    prompt_text(&client.request("prompts/get", &draft_worklogs(&all_dates())));
    let read = client.request("resources/read", &json!({ "uri": SCHEMA_URI }));
    assert!(read["result"]["contents"][0]["text"].is_string());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

// ----- calls ---------------------------------------------------------------------------------

#[test]
fn every_answer_matches_its_output_schema_and_the_budget() {
    let db = seeded_db();
    for flags in [
        exposure(true, true, false),
        exposure(true, true, true),
        exposure(false, false, true),
    ] {
        let mut client = Client::new(&db.path, flags);
        let list = client.request("tools/list", &json!({}));
        for (tool, answer) in every_answer(&mut client) {
            let i = TOOLS.iter().position(|n| *n == tool).unwrap();
            assert_matches(&list["result"]["tools"][i]["outputSchema"], &answer);
            assert!(answer.to_string().len() <= RESPONSE_BUDGET_BYTES);
        }
    }
}

#[test]
fn the_tools_answer_from_the_database() {
    let db = seeded_db();
    let mut client = Client::new(&db.path, Exposure::default());

    let status = structured(&client.call("get_status", &json!({})));
    assert_eq!(status["serverVersion"], SERVER_VERSION);
    assert_eq!(status["exportSchemaVersion"], "1.1");
    assert_eq!(status["database"]["state"], "ready");
    assert_eq!(status["exposure"]["developmentActivity"], false);
    assert_eq!(status["limits"]["maxRangeDays"], 31);
    let zone = iana_time_zone::get_timezone().ok();
    assert_eq!(status["timeZone"]["name"], json!(zone));

    let days = structured(&client.call("list_days", &all_dates()));
    assert_eq!(days["range"]["timeZone"], json!(zone));
    let rows = days["days"].as_array().unwrap();
    let dates: Vec<&str> = rows.iter().map(|d| d["date"].as_str().unwrap()).collect();
    assert_eq!(dates, DATES);
    // Entries stay under the local date they were decided for, in every time zone.
    assert_eq!(rows[1]["reviewState"], "inProgress");
    assert_eq!(rows[4]["reviewState"], "reviewed");
    let tracked: i64 = rows.iter().map(|d| d["trackedMs"].as_i64().unwrap()).sum();
    assert_eq!(tracked, 90 * 60 * 1000);

    let entries = structured(&client.call("get_entries", &all_dates()));
    assert_eq!(entries["groupBy"], "dayProject", "the default");
    assert_eq!(entries["totals"]["approvedCount"], 4);
    assert_eq!(entries["totals"]["unobservedMs"], 30 * 60 * 1000);
    assert_eq!(entries["warnings"]["draftDays"][0]["date"], "2026-12-07");

    let day = structured(&client.call("get_day", &json!({ "date": "2026-12-07" })));
    assert_eq!(day["detail"], "summary", "the default");
    assert_eq!(day["entries"].as_array().unwrap().len(), 2);
    assert_eq!(day["entriesSummary"]["draftCount"], 1);

    let items: usize = DATES
        .iter()
        .flat_map(|date| timeline(&mut client, date))
        .map(|page| page["timeline"]["items"].as_array().unwrap().len())
        .sum();
    assert!(items >= 6, "{items} timeline items");
}

#[test]
fn bad_arguments_are_invalid_params_with_a_readable_message() {
    let db = seeded_db();
    let missing = tempfile::tempdir().unwrap();
    // Arguments are checked before the database, so a missing one changes nothing.
    for path in [db.path.clone(), missing.path().join("worklog.db")] {
        let mut client = Client::new(&path, Exposure::default());
        for (tool, arguments, expected) in [
            ("list_days", json!({}), "missing field `startDate`"),
            (
                "list_days",
                json!({ "startDate": "2026-12-07" }),
                "missing field `endDate`",
            ),
            (
                "list_days",
                json!({ "startDate": "07-12-2026", "endDate": "2026-12-08" }),
                "invalid startDate",
            ),
            (
                "list_days",
                json!({ "startDate": 20261207, "endDate": "2026-12-08" }),
                "expected a string",
            ),
            (
                "get_entries",
                json!({ "startDate": "2026-12-08", "endDate": "2026-12-07" }),
                "before the start date",
            ),
            (
                "get_entries",
                json!({ "startDate": "2026-12-01", "endDate": "2027-01-01" }),
                "32 days",
            ),
            (
                "get_entries",
                json!({ "startDate": "2026-12-07", "endDate": "2026-12-08", "groupBy": "week" }),
                "unknown variant `week`",
            ),
            (
                "get_entries",
                json!({ "startDate": "2026-12-07", "endDate": "2026-12-08", "path": "C:\\" }),
                "unknown field `path`",
            ),
            ("get_day", json!({ "date": "yesterday" }), "YYYY-MM-DD"),
            (
                "get_day",
                json!({ "date": "2026-12-07", "detail": "full" }),
                "unknown variant `full`",
            ),
        ] {
            let message = invalid_params(&client.call(tool, &arguments));
            assert!(message.contains(expected), "{tool}: {message}");
        }
        invalid_params(&client.call("delete_everything", &json!({})));
        // The server goes on after errors.
        structured(&client.call("get_status", &json!({})));
    }
}

#[test]
fn a_bad_cursor_is_invalid_params() {
    let db = seeded_db();
    let mut client = Client::new(&db.path, Exposure::default());
    for (arguments, expected) in [
        (
            json!({ "date": "2026-12-07", "detail": "timeline", "cursor": "page 2" }),
            "cursor",
        ),
        (
            json!({ "date": "2026-12-07", "detail": "timeline", "cursor": "tl1:2026-12-08:1:0" }),
            "belongs to 2026-12-08",
        ),
        (
            json!({ "date": "2026-12-07", "cursor": "tl1:2026-12-07:1:0" }),
            "with detail",
        ),
    ] {
        let message = invalid_params(&client.call("get_day", &arguments));
        assert!(message.contains(expected), "{message}");
    }
}

// ----- the database is only read -----------------------------------------------------------

#[test]
fn a_missing_database_is_a_tool_error_and_never_created() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worklog.db");
    let mut client = Client::new(&path, Exposure::default());
    let status = structured(&client.call("get_status", &json!({})));
    assert_eq!(status["database"]["state"], "missing");
    let hint = status["database"]["message"].as_str().unwrap();
    assert!(hint.contains("start the app once"), "{hint}");
    for tool in ["list_days", "get_entries", "get_day"] {
        let text = tool_error(&client.call(tool, &good_arguments(tool)));
        assert!(
            text.starts_with("No Worklog Assistant database found at"),
            "{text}"
        );
        assert!(text.contains("start the app once"), "{text}");
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    // Each call opens the database anew, so it is found as soon as the app made it.
    drop(SqliteStore::open(&path, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap());
    let status = structured(&client.call("get_status", &json!({})));
    assert_eq!(status["database"]["state"], "ready");
    structured(&client.call("list_days", &all_dates()));
}

#[test]
fn another_schema_version_is_a_tool_error_that_says_what_to_update() {
    let expected = Source::expected_schema_version();
    for (version, state, text) in [
        (
            expected + 1,
            "serverOutdated",
            "Worklog Assistant was updated; update worklog-mcp to the same version",
        ),
        (
            expected - 1,
            "databaseOutdated",
            "start the updated app once",
        ),
    ] {
        let db = empty_db();
        set_user_version(&db, version);
        let mut client = Client::new(&db.path, Exposure::default());
        let status = structured(&client.call("get_status", &json!({})));
        assert_eq!(status["database"]["state"], state);
        assert_eq!(status["database"]["schemaVersion"], version);
        for tool in ["list_days", "get_entries", "get_day"] {
            let error = tool_error(&client.call(tool, &good_arguments(tool)));
            assert!(error.contains(text), "{error}");
        }
    }
}

#[test]
fn a_file_that_is_not_a_database_is_a_tool_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worklog.db");
    std::fs::write(
        &path,
        "not a database, but long enough to be read as one".repeat(100),
    )
    .unwrap();
    let mut client = Client::new(&path, Exposure::default());
    let status = structured(&client.call("get_status", &json!({})));
    assert_eq!(status["database"]["state"], "unreadable");
    let error = tool_error(&client.call("list_days", &all_dates()));
    assert!(error.starts_with("Could not read"), "{error}");
}

#[test]
fn every_tool_leaves_the_database_exactly_as_it_was() {
    let db = seeded_db();
    let observer = Connection::open_with_flags(&db.path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let before = checksum(&observer);
    let version = data_version(&observer);
    let mut client = Client::new(&db.path, exposure(true, true, true));
    every_answer(&mut client);
    assert_eq!(data_version(&observer), version, "nobody committed");
    assert_eq!(checksum(&observer), before);
}

#[test]
fn answers_are_consistent_while_the_app_is_tracking() {
    let db: Db = empty_db();
    let mut client = Client::new(&db.path, Exposure::default());
    let done = AtomicBool::new(false);
    let start = utc("2026-12-07T10:00:00Z");
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let mut store = SqliteStore::open(
                &db.path,
                OpenMode::ReadWriteMigrate,
                StoreOptions::default(),
            )
            .unwrap();
            let session = store.start_session(start).unwrap();
            let mut open = None;
            let mut at = start;
            let mut commits = 0;
            // Until the reader is done, and at most four hours of tracked time.
            while !done.load(Ordering::Relaxed) && commits < 4 * 3600 {
                open = store
                    .apply_update(&SegmentUpdate {
                        session_id: session.id,
                        heartbeat_at: at,
                        extend: open.map(|o| (o, at)),
                        discard: None,
                        open: Some((
                            NewSegment::Activity(ActivityDetails {
                                pid: None,
                                process_name: Some("Code.exe".into()),
                                executable_path: None,
                                window_title: None,
                                title_state: TitleState::Unavailable,
                            }),
                            at,
                        )),
                    })
                    .unwrap();
                at += chrono::TimeDelta::seconds(1);
                commits += 1;
            }
            store
                .finish_session(
                    session.id,
                    at,
                    SessionStatus::Stopped,
                    open.map(|o| (o, at)),
                )
                .unwrap();
            commits
        });
        let mut totals = std::collections::BTreeSet::new();
        for _ in 0..20 {
            for date in ["2026-12-07", "2026-12-08"] {
                let day = structured(&client.call("get_day", &json!({ "date": date })));
                let sum = |list: &str, field: &str| -> i64 {
                    day[list]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v[field].as_i64().unwrap())
                        .sum()
                };
                let active = day["summary"]["activeMs"].as_i64().unwrap();
                assert_eq!(sum("sessions", "activeMs"), active);
                assert_eq!(sum("applications", "activeMs"), active);
                totals.insert(active);
            }
        }
        done.store(true, Ordering::Relaxed);
        assert!(writer.join().unwrap() > 0);
        assert!(totals.len() > 1, "the reads overlapped the writes");
    });
}

// ----- privacy -------------------------------------------------------------------------------

#[test]
fn every_flag_holds_through_the_server() {
    let db = seeded_db();
    for titles in [true, false] {
        for notes in [true, false] {
            for activity in [true, false] {
                let flags = exposure(titles, notes, activity);
                let mut client = Client::new(&db.path, flags);
                let answers = every_answer(&mut client);
                let status = &answers.last().unwrap().1;
                assert_eq!(
                    status["exposure"],
                    json!({
                        "windowTitles": if titles { "appSetting" } else { "excluded" },
                        "notes": notes,
                        "developmentActivity": activity,
                    })
                );
                let text: String = answers.iter().map(|(_, a)| a.to_string()).collect();
                assert_never_leaks(&text);
                assert!(text.contains("Code.exe"));
                if titles {
                    assert!(contains_all(&text, TITLE_SENTINELS), "{flags:?}");
                } else {
                    assert!(!contains_any(&text, TITLE_SENTINELS), "{flags:?}");
                }
                if notes {
                    assert!(contains_all(&text, NOTE_SENTINELS), "{flags:?}");
                } else {
                    assert!(!contains_any(&text, NOTE_SENTINELS), "{flags:?}");
                }
                if activity {
                    assert!(contains_all(&text, ACTIVITY_VISIBLE), "{flags:?}");
                } else {
                    assert!(!contains_any(&text, ACTIVITY_VISIBLE), "{flags:?}");
                }
            }
        }
    }
}

#[test]
fn titles_redacted_in_the_app_stay_hidden() {
    let db = seeded_db();
    redact_titles(&db);
    let mut client = Client::new(&db.path, exposure(true, true, true));
    let text: String = every_answer(&mut client)
        .iter()
        .map(|(_, a)| a.to_string())
        .collect();
    assert_never_leaks(&text);
    assert!(!contains_any(&text, TITLE_SENTINELS));
}
