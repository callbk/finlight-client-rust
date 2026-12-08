//! The one filter set of search, stream and raw stream (contract 2.2 and 3.2).
//!
//! `ARTICLE_FILTER_KEYS` and `RAW_FILTER_KEYS` are the only lists of filter names. The request
//! builders and the checks of untyped parameters (`from_json`) are derived from them, and a test
//! compares them with the contract and with the fields of the three parameter types.

use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::vocab::{CompanyRole, EventDirection, EventType, Importance, SourceType};

/// The 19 article filters, in the order of the contract. Search, stream and the webhook criteria
/// take all of them.
pub const ARTICLE_FILTER_KEYS: &[&str] = &[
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

/// The filters of the raw stream: the subset that exists before tagging.
pub const RAW_FILTER_KEYS: &[&str] = &[
    "query",
    "sources",
    "excludeSources",
    "sourceTypes",
    "excludeSourceTypes",
    "languages",
];

const SEARCH_CHANNEL_KEYS: &[&str] = &[
    "from", "to", "orderBy", "order", "limit", "cursor", "include",
];
const STREAM_CHANNEL_KEYS: &[&str] = &["include", "includeUpdates", "clientNonce"];
const RAW_CHANNEL_KEYS: &[&str] = &["includeUpdates", "clientNonce"];

/// Keys the server answers with `use include with payloadVersion 3` (or `unknown field` on raw).
const V2_SWITCHES: &[&str] = &[
    "includeContent",
    "includeEntities",
    "includeEvents",
    "extended",
];
/// Keys of the search that a stream does not take.
const REST_ONLY: &[&str] = &["from", "to", "orderBy", "order", "limit", "cursor"];

/// Which request a parameter object is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    Search,
    Stream,
    Raw,
}

impl Channel {
    /// The name in error texts.
    fn method(self) -> &'static str {
        match self {
            Channel::Search => "search",
            Channel::Stream => "stream",
            Channel::Raw => "raw_stream",
        }
    }

    fn takes(self, key: &str) -> bool {
        let (filters, channel) = match self {
            Channel::Search => (ARTICLE_FILTER_KEYS, SEARCH_CHANNEL_KEYS),
            Channel::Stream => (ARTICLE_FILTER_KEYS, STREAM_CHANNEL_KEYS),
            Channel::Raw => (RAW_FILTER_KEYS, RAW_CHANNEL_KEYS),
        };
        filters.contains(&key) || channel.contains(&key)
    }
}

/// The rows of the table of the contract texts, in the order of the checks: when several keys
/// fail, the one with the earliest row is reported.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Row {
    RawInclude,
    RenamedLanguage,
    RenamedExcludeEmptyContent,
    RenamedSource,
    V2Switch,
    RestOnly,
    PayloadVersion,
    NotOnRaw,
    Unknown,
}

/// The issue text of the contract for a key the request does not take, with its row in the
/// table of the contract texts: `include` on raw, the renames, the v2 switches, the REST-only
/// keys, `payloadVersion`, the filters raw lacks, then any other key. `from_json` takes wire
/// keys, so the hints name wire keys.
fn key_issue(channel: Channel, key: &str, value: &Value) -> Option<(Row, String)> {
    let stream = channel != Channel::Search;
    if channel == Channel::Raw && key == "include" {
        let values: Vec<&str> = value
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let issue = if values.is_empty() {
            "raw delivers the skeleton only".to_owned()
        } else {
            format!("raw delivers the skeleton only: {}", values.join(", "))
        };
        return Some((Row::RawInclude, issue));
    }
    if channel.takes(key) {
        return None;
    }
    let issue = match key {
        "language" => (Row::RenamedLanguage, "renamed to languages"),
        "excludeEmptyContent" => (Row::RenamedExcludeEmptyContent, "renamed to hasContent"),
        "source" => (Row::RenamedSource, "renamed to sources"),
        k if V2_SWITCHES.contains(&k) => (
            Row::V2Switch,
            if channel == Channel::Raw {
                "unknown field"
            } else {
                "use include with payloadVersion 3"
            },
        ),
        k if REST_ONLY.contains(&k) => (Row::RestOnly, "not available on a stream"),
        "payloadVersion" if stream => (Row::PayloadVersion, "set by the SDK; leave it out"),
        k if channel == Channel::Raw && ARTICLE_FILTER_KEYS.contains(&k) => (
            Row::NotOnRaw,
            "not available on raw: raw is delivered before tagging",
        ),
        _ => (Row::Unknown, "unknown field"),
    };
    Some((issue.0, issue.1.to_owned()))
}

/// Rejects the first key the request does not take, with the text of the contract:
/// `<method> parameter "<key>": <issue>`.
pub(crate) fn check_keys(channel: Channel, object: &Map<String, Value>) -> Result<()> {
    let first = object
        .iter()
        .filter_map(|(key, value)| key_issue(channel, key, value).map(|(rank, i)| (rank, key, i)))
        .min_by_key(|(rank, _, _)| *rank);
    match first {
        Some((_, key, issue)) => Err(Error::validation(
            format!("{} parameter \"{key}\": {issue}", channel.method()),
            Some(key),
        )),
        None => Ok(()),
    }
}

/// Borrowed view of the filters of any of the three parameter types. A raw stream leaves the
/// 13 filters it does not have unset.
#[derive(Default)]
pub(crate) struct Filters<'a> {
    pub query: Option<&'a String>,
    pub sources: Option<&'a Vec<String>>,
    pub opt_in_sources: Option<&'a Vec<String>>,
    pub exclude_sources: Option<&'a Vec<String>>,
    pub source_types: Option<&'a Vec<SourceType>>,
    pub exclude_source_types: Option<&'a Vec<SourceType>>,
    pub languages: Option<&'a Vec<String>>,
    pub tickers: Option<&'a Vec<String>>,
    pub countries: Option<&'a Vec<String>>,
    pub categories: Option<&'a Vec<String>>,
    pub has_content: Option<bool>,
    pub roles: Option<&'a Vec<CompanyRole>>,
    pub min_relevance: Option<f64>,
    pub sectors: Option<&'a Vec<String>>,
    pub company_countries: Option<&'a Vec<String>>,
    pub exchanges: Option<&'a Vec<String>>,
    pub event_types: Option<&'a Vec<EventType>>,
    pub event_directions: Option<&'a Vec<EventDirection>>,
    pub min_importance: Option<&'a Importance>,
}

fn list<T: AsRef<str>>(value: Option<&Vec<T>>) -> Option<Value> {
    value.map(|items| {
        Value::Array(
            items
                .iter()
                .map(|v| Value::String(v.as_ref().to_owned()))
                .collect(),
        )
    })
}

impl Filters<'_> {
    /// The wire value of one filter; `None` when it is not set. Shape checks (not empty, 0 to 1)
    /// are the same on every channel.
    fn value(&self, key: &str) -> Result<Option<Value>> {
        Ok(match key {
            "query" => self.query.map(|v| Value::String(v.clone())),
            "sources" => list(self.sources),
            "optInSources" => list(self.opt_in_sources),
            "excludeSources" => list(self.exclude_sources),
            "sourceTypes" => list(self.source_types),
            "excludeSourceTypes" => list(self.exclude_source_types),
            "languages" => {
                if self.languages.is_some_and(|l| l.is_empty()) {
                    return Err(Error::validation(
                        "languages must not be empty; leave it out for the server default",
                        Some("languages"),
                    ));
                }
                list(self.languages)
            }
            "tickers" => list(self.tickers),
            "countries" => list(self.countries),
            "categories" => list(self.categories),
            "hasContent" => self.has_content.map(Value::Bool),
            "roles" => list(self.roles),
            "minRelevance" => match self.min_relevance {
                None => None,
                Some(v) => {
                    if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                        return Err(Error::validation(
                            "minRelevance must be between 0 and 1",
                            Some("minRelevance"),
                        ));
                    }
                    serde_json::Number::from_f64(v).map(Value::Number)
                }
            },
            "sectors" => list(self.sectors),
            "companyCountries" => list(self.company_countries),
            "exchanges" => list(self.exchanges),
            "eventTypes" => list(self.event_types),
            "eventDirections" => list(self.event_directions),
            "minImportance" => self
                .min_importance
                .map(|v| Value::String(v.as_str().to_owned())),
            other => unreachable!("{other} is not in ARTICLE_FILTER_KEYS"),
        })
    }

    /// Writes every set filter into `map` under its wire name.
    pub(crate) fn put(&self, map: &mut Map<String, Value>) -> Result<()> {
        for key in ARTICLE_FILTER_KEYS {
            if let Some(value) = self.value(key)? {
                map.insert((*key).to_owned(), value);
            }
        }
        Ok(())
    }
}

/// Builds the view of the 19 filters of a parameter type that has all of them.
macro_rules! article_filters {
    ($p:expr) => {
        $crate::filters::Filters {
            query: $p.query.as_ref(),
            sources: $p.sources.as_ref(),
            opt_in_sources: $p.opt_in_sources.as_ref(),
            exclude_sources: $p.exclude_sources.as_ref(),
            source_types: $p.source_types.as_ref(),
            exclude_source_types: $p.exclude_source_types.as_ref(),
            languages: $p.languages.as_ref(),
            tickers: $p.tickers.as_ref(),
            countries: $p.countries.as_ref(),
            categories: $p.categories.as_ref(),
            has_content: $p.has_content,
            roles: $p.roles.as_ref(),
            min_relevance: $p.min_relevance,
            sectors: $p.sectors.as_ref(),
            company_countries: $p.company_countries.as_ref(),
            exchanges: $p.exchanges.as_ref(),
            event_types: $p.event_types.as_ref(),
            event_directions: $p.event_directions.as_ref(),
            min_importance: $p.min_importance.as_ref(),
        }
    };
}
pub(crate) use article_filters;

/// Builds the view of the 6 raw filters.
macro_rules! raw_filters {
    ($p:expr) => {
        $crate::filters::Filters {
            query: $p.query.as_ref(),
            sources: $p.sources.as_ref(),
            exclude_sources: $p.exclude_sources.as_ref(),
            source_types: $p.source_types.as_ref(),
            exclude_source_types: $p.exclude_source_types.as_ref(),
            languages: $p.languages.as_ref(),
            ..Default::default()
        }
    };
}
pub(crate) use raw_filters;
