// Copyright 2026 Oxide Computer Company

use std::collections::BTreeMap;

use ::httpmock::When;
use serde::Serialize;

use crate::progenitor_client::QuerySerializer;

/// Match decoded query pairs using the same serialization as the client.
/// Scalars use presence matching. Arrays require the exact values in any order.
pub fn match_query_param<T: Serialize>(mut when: When, name: &str, value: &T) -> When {
    let mut is_sequence = false;
    let mut encoded = form_urlencoded::Serializer::new(String::new());
    value
        .serialize(QuerySerializer {
            name,
            inner: serde_urlencoded::Serializer::new(&mut encoded),
            is_sequence: Some(&mut is_sequence),
        })
        .expect("failed to serialize query parameter");
    let pairs = form_urlencoded::parse(encoded.finish().as_bytes())
        .into_owned()
        .collect::<Vec<_>>();
    if pairs.is_empty() {
        return when.query_param_missing(name);
    }
    if is_sequence {
        let exact = |s: &str| format!(r"\A{}\z", regex::escape(s));
        let key = exact(name);
        when = when.query_param_count(key.as_str(), "(?s).*", pairs.len());
        let mut counts = BTreeMap::new();
        for (_, value) in pairs {
            *counts.entry(value).or_default() += 1;
        }
        for (value, count) in counts {
            when = when.query_param_count(key.as_str(), exact(&value), count);
        }
    } else {
        for (key, value) in pairs {
            when = when.query_param(key, value);
        }
    }
    when
}
