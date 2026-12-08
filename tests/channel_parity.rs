//! One filter set on search, stream and raw stream; dedupe on `eventId`; frame metadata.
//! Everything runs against the in-process WebSocket server on 127.0.0.1 and the kit fixtures.

mod common;

use std::collections::BTreeSet;
use std::io::Write;
use std::sync::{Arc, Mutex};

use finlight::{
    ARTICLE_FILTER_KEYS, Client, Config, DEDUPE_CACHE_SIZE, Error, FinlightStream, IncludeBlock,
    RAW_FILTER_KEYS, RawStreamParams, SearchParams, SourceType, StreamEvent, StreamOptions,
    StreamParams,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use common::ws_mock::WsMock;
use common::{KIT_API_KEY, advance, load, run_paused, settle, spawn_spinner, wait_for};

/// The 19 filters of contract 2.2, in the order of the table, written down independently.
const CONTRACT_FILTERS: [&str; 19] = [
    "query",
    "sources",
    "optInSources",
    "excludeSources",
    "sourceTypes",
    "excludeSourceTypes",
    "languages",
    "tickers",
    "countries",
    "categories",
    "hasContent",
    "roles",
    "minRelevance",
    "sectors",
    "companyCountries",
    "exchanges",
    "eventTypes",
    "eventDirections",
    "minImportance",
];

/// The raw subset (contract 3.2).
const CONTRACT_RAW_FILTERS: [&str; 6] = [
    "query",
    "sources",
    "excludeSources",
    "sourceTypes",
    "excludeSourceTypes",
    "languages",
];

const SEARCH_CHANNEL: [&str; 7] = [
    "from", "to", "orderBy", "order", "limit", "cursor", "include",
];
const STREAM_CHANNEL: [&str; 3] = ["include", "includeUpdates", "clientNonce"];
const RAW_CHANNEL: [&str; 2] = ["includeUpdates", "clientNonce"];

fn snake(wire: &str) -> String {
    let mut out = String::new();
    for c in wire.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Field names of a struct, read from its derived `Debug` output.
fn debug_fields(debug: &str) -> Vec<String> {
    debug
        .lines()
        .skip(1)
        .filter(|l| l.starts_with("    ") && !l.starts_with("     ") && l.contains(": "))
        .map(|l| l.trim().split(": ").next().unwrap().to_owned())
        .collect()
}

fn names(wire: &[&str]) -> Vec<String> {
    wire.iter().map(|k| snake(k)).collect()
}

// ---- types and key lists -------------------------------------------------------------------

#[test]
fn filter_lists_equal_the_contract() {
    assert_eq!(ARTICLE_FILTER_KEYS, CONTRACT_FILTERS);
    assert_eq!(RAW_FILTER_KEYS, CONTRACT_RAW_FILTERS);
    assert!(
        RAW_FILTER_KEYS
            .iter()
            .all(|k| ARTICLE_FILTER_KEYS.contains(k))
    );
}

#[test]
fn params_have_exactly_the_fields_of_the_lists() {
    let search = format!("{:#?}", SearchParams::new());
    let stream = format!("{:#?}", StreamParams::new());
    let raw = format!("{:#?}", RawStreamParams::new());
    let expect = |filters: &[&str], channel: &[&str]| {
        let mut all = names(filters);
        all.extend(names(channel));
        all.sort();
        all
    };
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    assert_eq!(
        sorted(debug_fields(&search)),
        expect(&CONTRACT_FILTERS, &SEARCH_CHANNEL)
    );
    assert_eq!(
        sorted(debug_fields(&stream)),
        expect(&CONTRACT_FILTERS, &STREAM_CHANNEL)
    );
    assert_eq!(
        sorted(debug_fields(&raw)),
        expect(&CONTRACT_RAW_FILTERS, &RAW_CHANNEL)
    );
}

fn sample(key: &str) -> Value {
    match key {
        "query" => json!("ticker:XMPL"),
        "hasContent" => json!(false),
        "minRelevance" => json!(0.5),
        "minImportance" => json!("high"),
        "clientNonce" => json!("c-mine"),
        "includeUpdates" => json!(true),
        "include" => json!(["companies"]),
        _ => json!(["x"]),
    }
}

fn all_keys(filters: &[&str], channel: &[&str]) -> Value {
    let mut m = serde_json::Map::new();
    for k in filters.iter().chain(channel) {
        m.insert((*k).to_owned(), sample(k));
    }
    Value::Object(m)
}

#[test]
fn every_key_of_the_lists_is_accepted_untyped_and_reaches_the_wire() {
    run_paused(async {
        let ws = WsMock::start().await;
        let spinner = spawn_spinner();
        let c = client(&ws, |b| b);
        let wire = all_keys(&CONTRACT_FILTERS, &STREAM_CHANNEL);
        let params = StreamParams::from_json(&wire.to_string()).unwrap();
        let mut s = c.stream(params, StreamOptions::new()).await.unwrap();
        let frame = ws.wait_dial(0).await.conn.unwrap().next("subscribe").await;
        let mut expected = wire.clone();
        expected["payloadVersion"] = json!(3);
        assert_eq!(frame, expected);
        s.close().await;

        let wire = all_keys(&CONTRACT_RAW_FILTERS, &RAW_CHANNEL);
        let params = RawStreamParams::from_json(&wire.to_string()).unwrap();
        let mut s = c.raw_stream(params, StreamOptions::new()).await.unwrap();
        let frame = ws.wait_dial(1).await.conn.unwrap().next("subscribe").await;
        let mut expected = wire.clone();
        expected["payloadVersion"] = json!(3);
        assert_eq!(frame, expected);
        s.close().await;
        spinner.abort();
    });
    let wire = all_keys(&CONTRACT_FILTERS, &SEARCH_CHANNEL);
    let mut wire = wire;
    wire["from"] = json!("2026-01-01");
    wire["to"] = json!("2026-02-01");
    wire["orderBy"] = json!("publishedAt");
    wire["order"] = json!("DESC");
    wire["limit"] = json!(10);
    wire["cursor"] = json!("abc");
    assert!(SearchParams::from_json(&wire.to_string()).is_ok());
}

#[test]
fn typed_setters_cover_the_stream_filters() {
    let p = StreamParams::new()
        .languages(["en", "de"])
        .has_content(false)
        .roles(["subject"])
        .min_relevance(0.5)
        .min_importance("high")
        .event_types(["mna"])
        .event_directions(["positive"])
        .sectors(["Technology"])
        .company_countries(["US"])
        .exchanges(["XNAS"])
        .client_nonce("c-mine");
    assert_eq!(p.languages, Some(vec!["en".to_owned(), "de".to_owned()]));
    assert_eq!(p.has_content, Some(false));
    assert_eq!(p.min_relevance, Some(0.5));
    assert_eq!(p.client_nonce.as_deref(), Some("c-mine"));
    let r = RawStreamParams::new()
        .languages(["en"])
        .client_nonce("c-raw");
    assert_eq!(r.languages, Some(vec!["en".to_owned()]));
}

// ---- local key errors, word for word from the contract ----------------------------------------

const SWITCH: &str = "use include with payloadVersion 3";

fn key_cases() -> Vec<(&'static str, String, String)> {
    let mut cases: Vec<(&'static str, String, String)> = Vec::new();
    let mut add = |method: &'static str, key: &str, value: &str, issue: &str| {
        cases.push((
            method,
            format!("{{\"{key}\":{value}}}"),
            format!("{method} parameter \"{key}\": {issue}"),
        ));
    };
    for method in ["search", "stream", "raw_stream"] {
        add(method, "language", "\"en\"", "renamed to languages");
        add(
            method,
            "excludeEmptyContent",
            "true",
            "renamed to hasContent",
        );
        add(method, "source", "\"a.example\"", "renamed to sources");
        add(method, "eventType", "[\"mna\"]", "unknown field");
        add(method, "bogus", "1", "unknown field");
        for key in [
            "includeContent",
            "includeEntities",
            "includeEvents",
            "extended",
        ] {
            let issue = if method == "raw_stream" {
                "unknown field"
            } else {
                SWITCH
            };
            add(method, key, "true", issue);
        }
    }
    for method in ["stream", "raw_stream"] {
        for key in ["from", "to", "orderBy", "order", "limit", "cursor"] {
            add(method, key, "\"x\"", "not available on a stream");
        }
        add(
            method,
            "payloadVersion",
            "3",
            "set by the SDK; leave it out",
        );
    }
    add("search", "payloadVersion", "3", "unknown field");
    for key in [
        "optInSources",
        "tickers",
        "countries",
        "categories",
        "hasContent",
        "roles",
        "minRelevance",
        "sectors",
        "companyCountries",
        "exchanges",
        "eventTypes",
        "eventDirections",
        "minImportance",
    ] {
        add(
            "raw_stream",
            key,
            &sample(key).to_string(),
            "not available on raw: raw is delivered before tagging",
        );
    }
    add(
        "raw_stream",
        "include",
        "[\"content\",\"events\"]",
        "raw delivers the skeleton only: content, events",
    );
    add(
        "raw_stream",
        "include",
        "[]",
        "raw delivers the skeleton only",
    );
    cases
}

fn parse(method: &str, json: &str) -> Error {
    match method {
        "search" => SearchParams::from_json(json).unwrap_err(),
        "stream" => StreamParams::from_json(json).unwrap_err(),
        _ => RawStreamParams::from_json(json).unwrap_err(),
    }
}

#[test]
fn unknown_keys_fail_locally_with_the_contract_text() {
    for (method, json, message) in key_cases() {
        let err = parse(method, &json);
        let Error::Validation(v) = &err else {
            panic!("{method} {json}: {err:?}");
        };
        assert_eq!(err.to_string(), message, "{method} {json}");
        let key = message.split('"').nth(1).unwrap();
        assert_eq!(v.param(), Some(key), "{method} {json}");
    }
}

#[test]
fn with_several_bad_keys_the_first_row_of_the_table_wins() {
    let err = StreamParams::from_json(r#"{"bogus":1,"language":"en","limit":3}"#).unwrap_err();
    assert_eq!(
        err.to_string(),
        "stream parameter \"language\": renamed to languages"
    );
    let err =
        RawStreamParams::from_json(r#"{"roles":["subject"],"include":["content"]}"#).unwrap_err();
    assert_eq!(
        err.to_string(),
        "raw_stream parameter \"include\": raw delivers the skeleton only: content"
    );
}

#[test]
fn a_null_include_on_raw_means_not_set() {
    let p = RawStreamParams::from_json(r#"{"query":"q","include":null}"#).unwrap();
    assert_eq!(p, RawStreamParams::new().query("q"));
    let err = RawStreamParams::from_json(r#"{"include":[]}"#).unwrap_err();
    assert_eq!(
        err.to_string(),
        "raw_stream parameter \"include\": raw delivers the skeleton only"
    );
}

// ---- shape checks on streams, as on search -----------------------------------------------------

#[test]
fn stream_and_raw_check_languages_and_relevance_locally() {
    run_paused(async {
        let ws = WsMock::start().await;
        let c = client(&ws, |b| b);
        let err = c
            .stream(
                StreamParams::new().languages(Vec::<String>::new()),
                StreamOptions::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(&err, Error::Validation(v) if v.param() == Some("languages")));
        let err = c
            .raw_stream(
                RawStreamParams::new().languages(Vec::<String>::new()),
                StreamOptions::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(&err, Error::Validation(v) if v.param() == Some("languages")));
        for bad in [1.5, -0.1, f64::NAN] {
            let err = c
                .stream(StreamParams::new().min_relevance(bad), StreamOptions::new())
                .await
                .unwrap_err();
            assert!(matches!(&err, Error::Validation(v) if v.param() == Some("minRelevance")));
        }
        let err = c
            .stream(StreamParams::new().client_nonce(""), StreamOptions::new())
            .await
            .unwrap_err();
        assert!(matches!(&err, Error::Validation(v) if v.param() == Some("clientNonce")));
        assert_eq!(ws.dial_count(), 0, "nothing was dialed");
    });
}

// ---- absent, false and [] reach the wire as set --------------------------------------------------

#[test]
fn absent_false_and_empty_lists_go_out_as_the_caller_set_them() {
    run_paused(async {
        let ws = WsMock::start().await;
        let spinner = spawn_spinner();
        let c = client(&ws, |b| b);
        let params = StreamParams::new()
            .query("q")
            .has_content(false)
            .tickers(Vec::<String>::new())
            .sources(Vec::<String>::new())
            .roles(Vec::<String>::new())
            .min_relevance(0.0)
            .client_nonce("c-mine");
        let mut s = c.stream(params, StreamOptions::new()).await.unwrap();
        let frame = ws.wait_dial(0).await.conn.unwrap().next("subscribe").await;
        assert_eq!(
            frame,
            json!({"payloadVersion": 3, "query": "q", "hasContent": false, "tickers": [],
                   "sources": [], "roles": [], "minRelevance": 0.0, "clientNonce": "c-mine"})
        );
        s.close().await;

        let raw = RawStreamParams::new()
            .sources(Vec::<String>::new())
            .exclude_source_types(Vec::<SourceType>::new())
            .client_nonce("c-raw");
        let mut s = c.raw_stream(raw, StreamOptions::new()).await.unwrap();
        let frame = ws.wait_dial(1).await.conn.unwrap().next("subscribe").await;
        assert_eq!(
            frame,
            json!({"payloadVersion": 3, "sources": [], "excludeSourceTypes": [], "clientNonce": "c-raw"})
        );
        s.close().await;

        // Nothing set: only the version and the nonce the SDK makes.
        let mut s = c
            .stream(StreamParams::new(), StreamOptions::new())
            .await
            .unwrap();
        let frame = ws.wait_dial(2).await.conn.unwrap().next("subscribe").await;
        let keys: BTreeSet<&str> = frame
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, BTreeSet::from(["payloadVersion", "clientNonce"]));
        assert!(frame["clientNonce"].as_str().unwrap().starts_with("c-"));
        s.close().await;
        spinner.abort();
    });
}

// ---- clientNonce ------------------------------------------------------------------------------

#[test]
fn a_set_client_nonce_goes_out_on_every_connection_an_unset_one_is_made_per_connection() {
    run_paused(async {
        let ws = WsMock::start().await;
        let spinner = spawn_spinner();
        let c = client(&ws, |b| b);
        let mut mine = c
            .stream(
                StreamParams::new().client_nonce("c-mine"),
                StreamOptions::new(),
            )
            .await
            .unwrap();
        let first = ws.wait_dial(0).await.conn.unwrap();
        assert_eq!(first.next("subscribe").await["clientNonce"], "c-mine");
        first.close(1001);
        redial(&ws, 1).await;
        let second = ws.dial(1).conn.unwrap();
        assert_eq!(second.next("subscribe").await["clientNonce"], "c-mine");
        mine.close().await;

        let mut own = c
            .stream(StreamParams::new(), StreamOptions::new())
            .await
            .unwrap();
        let first = ws.wait_dial(2).await.conn.unwrap();
        let a = first.next("subscribe").await["clientNonce"].clone();
        first.close(1001);
        redial(&ws, 3).await;
        let second = ws.dial(3).conn.unwrap();
        let b = second.next("subscribe").await["clientNonce"].clone();
        assert!(a.as_str().unwrap().starts_with("c-"));
        assert_ne!(a, b, "a new nonce for every connection");
        own.close().await;
        spinner.abort();
    });
}

// ---- frames and dedupe ----------------------------------------------------------------------

fn client(
    ws: &WsMock,
    tune: impl FnOnce(finlight::ConfigBuilder) -> finlight::ConfigBuilder,
) -> Client {
    let builder = Config::builder(KIT_API_KEY)
        .wss_url(ws.url.clone())
        .base_url("http://127.0.0.1:9");
    Client::new(tune(builder).build().unwrap()).unwrap()
}

fn article(id: &str) -> Value {
    let mut data = load("fixtures/decode/full-article.json")["wire"].clone();
    data["id"] = json!(id);
    data
}

fn frame(event: &str, event_id: &str, id: &str) -> Value {
    let mut f = json!({
        "eventId": event_id,
        "event": event,
        "occurredAt": "2026-09-18T12:03:05.123Z",
        "payloadVersion": 3,
        "data": article(id),
    });
    if event == "article.updated" {
        f["changedFields"] = json!(["title", "summary"]);
    }
    f
}

fn small_frame(event_id: &str) -> Value {
    json!({
        "eventId": event_id,
        "event": "article.created",
        "occurredAt": "2026-09-18T12:03:05.123Z",
        "payloadVersion": 3,
        "data": {"id": "EU8JwpsZ8iJehuyPZjMqRz", "link": "https://n.example.com/a",
                 "source": {"domain": "n.example.com", "type": "financial_media"}, "title": "t"},
    })
}

struct Pump {
    items: Arc<Mutex<Vec<StreamEvent>>>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

fn pump(mut stream: FinlightStream) -> Pump {
    let items = Arc::new(Mutex::new(Vec::new()));
    let out = items.clone();
    let (stop, mut stop_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                item = stream.next() => match item {
                    Some(Ok(e)) => out.lock().unwrap().push(e),
                    Some(Err(e)) => panic!("terminal error: {e}"),
                    None => break,
                }
            }
        }
        stream.close().await;
    });
    Pump { items, stop, task }
}

impl Pump {
    fn len(&self) -> usize {
        self.items.lock().unwrap().len()
    }

    fn pairs(&self) -> Vec<(String, String)> {
        self.items
            .lock()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e.kind.as_str().to_owned(),
                    e.event_id.clone().unwrap_or_default(),
                )
            })
            .collect()
    }

    async fn wait(&self, n: usize) {
        wait_for("stream items", || self.len() >= n).await;
    }

    async fn finish(self) {
        let _ = self.stop.send(());
        wait_for("pump to stop", || self.task.is_finished()).await;
        self.task.await.unwrap();
    }
}

/// Advances the paused clock until the stream dialed again.
async fn redial(ws: &WsMock, index: usize) {
    for _ in 0..30 {
        if ws.dial_count() > index {
            break;
        }
        advance(1000).await;
    }
    ws.wait_dial(index).await;
}

#[test]
fn frame_metadata_reaches_the_item_and_a_frame_without_event_id_is_delivered() {
    run_paused(async {
        let ws = WsMock::start().await;
        let spinner = spawn_spinner();
        let c = client(&ws, |b| b);
        let stream = c
            .stream(StreamParams::new(), StreamOptions::new())
            .await
            .unwrap();
        let p = pump(stream);
        let conn = ws.wait_dial(0).await.conn.unwrap();
        conn.send(&frame("article.created", "evt_1", "EU8JwpsZ8iJehuyPZjMqRz"));
        conn.send(&frame("article.updated", "evt_2", "EU8JwpsZ8iJehuyPZjMqRz"));
        // Without an eventId there is nothing to dedupe on: both copies come through.
        let mut bare = frame("article.created", "x", "EU8JwpsZ8iJehuyPZjMqRz");
        bare.as_object_mut().unwrap().remove("eventId");
        conn.send(&bare);
        conn.send(&bare);
        p.wait(4).await;
        {
            let items = p.items.lock().unwrap();
            assert_eq!(items[0].event_id.as_deref(), Some("evt_1"));
            assert_eq!(
                items[0].occurred_at.as_deref(),
                Some("2026-09-18T12:03:05.123Z")
            );
            assert_eq!(items[0].payload_version, Some(3));
            assert_eq!(items[0].changed_fields, None);
            assert_eq!(
                items[1].changed_fields,
                Some(vec!["title".to_owned(), "summary".to_owned()])
            );
            assert_eq!(items[2].event_id, None);
            assert_eq!(items[2].data.as_ref().unwrap().id, "EU8JwpsZ8iJehuyPZjMqRz");
        }
        p.finish().await;
        spinner.abort();
    });
}

#[test]
fn a_replay_after_a_reconnect_is_dropped_and_an_update_comes_through() {
    for raw in [false, true] {
        run_paused(async move {
            let ws = WsMock::start().await;
            let spinner = spawn_spinner();
            let c = client(&ws, |b| b);
            let stream = if raw {
                c.raw_stream(RawStreamParams::new(), StreamOptions::new())
                    .await
                    .unwrap()
            } else {
                c.stream(StreamParams::new(), StreamOptions::new())
                    .await
                    .unwrap()
            };
            let p = pump(stream);
            let first = ws.wait_dial(0).await.conn.unwrap();
            first.send(&frame("article.created", "evt_1", "EU8JwpsZ8iJehuyPZjMqRz"));
            p.wait(1).await;
            first.close(1001);
            redial(&ws, 1).await;
            let second = ws.dial(1).conn.unwrap();
            second.next("re-subscribe").await;
            second.send(&frame("article.created", "evt_1", "EU8JwpsZ8iJehuyPZjMqRz"));
            second.send(&frame("article.updated", "evt_2", "EU8JwpsZ8iJehuyPZjMqRz"));
            p.wait(2).await;
            settle().await;
            assert_eq!(
                p.pairs(),
                vec![
                    ("created".to_owned(), "evt_1".to_owned()),
                    ("updated".to_owned(), "evt_2".to_owned())
                ],
                "raw={raw}"
            );
            p.finish().await;
            spinner.abort();
        });
    }
}

#[test]
fn two_streams_of_one_client_never_share_a_cache() {
    run_paused(async {
        let ws = WsMock::start().await;
        let spinner = spawn_spinner();
        let c = client(&ws, |b| b);
        let a = pump(
            c.stream(
                StreamParams::new().include([IncludeBlock::COMPANIES]),
                StreamOptions::new(),
            )
            .await
            .unwrap(),
        );
        let b = pump(
            c.stream(
                StreamParams::new().include([IncludeBlock::EVENTS]),
                StreamOptions::new(),
            )
            .await
            .unwrap(),
        );
        let d0 = ws.wait_dial(0).await.conn.unwrap();
        let d1 = ws.wait_dial(1).await.conn.unwrap();
        d0.next("subscribe").await;
        d1.next("subscribe").await;
        for conn in [&d0, &d1] {
            conn.send(&frame(
                "article.created",
                "evt_same",
                "EU8JwpsZ8iJehuyPZjMqRz",
            ));
        }
        a.wait(1).await;
        b.wait(1).await;
        settle().await;
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 1);
        a.finish().await;
        b.finish().await;
        spinner.abort();
    });
}

/// Sends `count` distinct ids, then the oldest, the newest and the first again.
async fn overflow(cache_size: Option<usize>, count: usize) -> Vec<String> {
    let ws = WsMock::start().await;
    let spinner = spawn_spinner();
    let c = client(&ws, |b| match cache_size {
        Some(n) => b.dedupe_cache_size(n),
        None => b,
    });
    let p = pump(
        c.stream(StreamParams::new(), StreamOptions::new())
            .await
            .unwrap(),
    );
    let conn = ws.wait_dial(0).await.conn.unwrap();
    for i in 1..=count {
        conn.send(&small_frame(&format!("evt_{i}")));
    }
    p.wait(count).await;
    conn.send(&small_frame("evt_2"));
    conn.send(&small_frame(&format!("evt_{count}")));
    conn.send(&small_frame("evt_1"));
    p.wait(count + 1).await;
    settle().await;
    let ids: Vec<String> = p
        .pairs()
        .into_iter()
        .skip(count)
        .map(|(_, id)| id)
        .collect();
    p.finish().await;
    spinner.abort();
    ids
}

#[test]
fn the_cache_is_bounded_and_forgets_the_oldest_first() {
    assert_eq!(DEDUPE_CACHE_SIZE, 10_000);
    assert_eq!(Config::new("k").dedupe_cache_size, DEDUPE_CACHE_SIZE);
    // Cap + 1 frames: evt_1 is evicted, evt_2 and the newest are still known.
    run_paused(async {
        assert_eq!(overflow(None, 10_001).await, vec!["evt_1"]);
    });
    // A configured size is honored, a size above the cap is cut to the cap.
    run_paused(async {
        assert_eq!(overflow(Some(500), 501).await, vec!["evt_1"]);
    });
    run_paused(async {
        assert_eq!(overflow(Some(50_000), 10_001).await, vec!["evt_1"]);
    });
}

#[test]
fn a_cache_size_of_zero_turns_dedupe_off() {
    run_paused(async {
        let ws = WsMock::start().await;
        let spinner = spawn_spinner();
        let c = client(&ws, |b| b.dedupe_cache_size(0));
        let p = pump(
            c.stream(StreamParams::new(), StreamOptions::new())
                .await
                .unwrap(),
        );
        let conn = ws.wait_dial(0).await.conn.unwrap();
        for _ in 0..3 {
            conn.send(&small_frame("evt_1"));
        }
        p.wait(3).await;
        assert_eq!(p.len(), 3);
        p.finish().await;
        spinner.abort();
    });
}

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn warnings_for(size: usize) -> String {
    let buf = Buf::default();
    let writer = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        let config = Config::builder("k")
            .dedupe_cache_size(size)
            .build()
            .unwrap();
        Client::new(config).unwrap();
    });
    String::from_utf8(buf.0.lock().unwrap().clone()).unwrap()
}

#[test]
fn a_size_above_the_cap_warns_once() {
    let text = warnings_for(50_000);
    assert_eq!(
        text.matches("dedupe_cache_size 50000 is above the maximum; using 10000")
            .count(),
        1,
        "{text}"
    );
    assert!(warnings_for(10_000).is_empty());
    assert!(warnings_for(0).is_empty());
}

// ---- compatibility of the released surface ---------------------------------------------------------

fn is_eq<T: Eq>() {}
fn is_send_sync<T: Send + Sync>() {}
fn is_send<T: Send>() {}

#[test]
fn the_released_trait_impls_stay() {
    is_eq::<StreamParams>();
    is_eq::<RawStreamParams>();
    is_send_sync::<Client>();
    is_send_sync::<StreamParams>();
    is_send::<FinlightStream>();
}

#[test]
fn stream_params_with_nan_equal_themselves_and_their_clone() {
    let p = StreamParams::new().query("q").min_relevance(f64::NAN);
    assert_eq!(p, p);
    assert_eq!(p, p.clone());
    assert_ne!(p, StreamParams::new().query("q").min_relevance(0.5));
    assert_ne!(p, StreamParams::new().query("q"));
    assert_ne!(p.clone().query("other"), p);
    assert_eq!(
        StreamParams::new().min_relevance(0.5),
        StreamParams::new().min_relevance(0.5)
    );
}
