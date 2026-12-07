// Copyright 2026 Oxide Computer Company

use std::collections::BTreeMap;

use ::httpmock::When;
use serde::Serialize;

use crate::QueryParam;

/// Match decoded query pairs using the same serialization as the client.
/// Scalars use presence matching. Arrays require the exact values in any order.
pub fn match_query_param<T: Serialize>(mut when: When, name: &str, value: &T) -> When {
    let mut is_sequence = false;
    let mut encoded = form_urlencoded::Serializer::new(String::new());
    // A scalar and a one-element array produce identical wire pairs.
    QueryParam::new(name, value)
        .serialize_with(serde_urlencoded::Serializer::new(&mut encoded), || {
            is_sequence = true
        })
        .expect("failed to serialize query parameter");
    let encoded = encoded.finish();
    if encoded.is_empty() {
        return when.query_param_missing(name);
    }
    let pairs = form_urlencoded::parse(encoded.as_bytes());
    if is_sequence {
        let exact = |s: &str| format!(r"\A{}\z", regex::escape(s));
        let key = exact(name);
        let mut counts = BTreeMap::new();
        for (_, value) in pairs {
            *counts.entry(value).or_default() += 1;
        }
        when = when.query_param_count(key.as_str(), "(?s).*", counts.values().sum::<usize>());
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
