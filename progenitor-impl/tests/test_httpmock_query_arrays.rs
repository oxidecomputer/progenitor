// Copyright 2026 Oxide Computer Company

#[allow(dead_code, unused_imports)]
mod httpmock_query_array_builder {
    include!("output/src/httpmock_query_array_builder.rs");
}

#[allow(dead_code, unused_imports)]
mod httpmock_query_array_httpmock {
    include!("output/src/httpmock_query_array_httpmock.rs");
}

use httpmock::MockServer;
use httpmock_query_array_builder::Client;
use httpmock_query_array_httpmock::MockServerExt;

#[tokio::test]
async fn mock_matches_generated_client() {
    let server = MockServer::start_async().await;
    let tags = vec!["a b".into(), "c+d".into()];
    let mock = server.list_widgets(|when, then| {
        when.tags(&tags);
        then.no_content();
    });
    Client::new(&server.base_url())
        .unwrap()
        .list_widgets()
        .tags(tags)
        .send()
        .await
        .unwrap();
    mock.assert_async().await;
}

#[tokio::test]
async fn arrays_match_exactly_in_any_order() {
    let server = MockServer::start_async().await;
    for (tags, query, matches) in [
        (&[][..], "", true),
        (&[], "tags=", false),
        (&["a"], "tags=a&tags=b", false),
        (&["a", "b"], "tags=a", false),
        (&["a.c"], "tags=abc", false),
        (&["a"], "tags=ab", false),
        (&["a", "a", "b"], "tags=b&tags=a&tags=a", true),
        (&["a", "a", "b"], "tags=b&tags=b&tags=a", false),
    ] {
        let expected = tags.iter().map(|s| s.to_string()).collect();
        let mock = server.list_widgets(|when, then| {
            when.tags(&expected);
            then.no_content();
        });
        let response = reqwest::get(format!("{}/widgets?{query}", server.base_url()))
            .await
            .unwrap();
        assert_eq!(response.status().is_success(), matches, "{tags:?}, {query}");
        mock.delete_async().await;
    }
}

#[tokio::test]
async fn scalar_matches_one_of_several_values() {
    let server = MockServer::start_async().await;
    let mock = server.list_widgets(|when, then| {
        when.label("a");
        then.no_content();
    });
    for (query, expected_calls) in [("label=b", 0), ("label=a&label=b", 1)] {
        reqwest::get(format!("{}/widgets?{query}", server.base_url()))
            .await
            .unwrap();
        mock.assert_calls_async(expected_calls).await;
    }
}
