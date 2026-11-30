// Copyright 2026 Oxide Computer Company

use std::{
    fs::File,
    path::{Path, PathBuf},
};

use progenitor_impl::{
    GenerationSettings, Generator, HooksMode, InterfaceStyle, TagStyle, TypeImpl, TypePatch,
    space_out_items,
};

use openapiv3::OpenAPI;
use proc_macro2::TokenStream;
use typify::typespace::TypespaceTrait;

fn load_api<P>(p: P) -> OpenAPI
where
    P: AsRef<Path> + std::clone::Clone + std::fmt::Debug,
{
    let mut f = File::open(p.clone()).unwrap();
    match serde_json::from_reader(f) {
        Ok(json_value) => json_value,
        _ => {
            f = File::open(p).unwrap();
            serde_yaml::from_reader(f).unwrap()
        }
    }
}

fn generate_formatted(progenitor: &Generator) -> String {
    let content = progenitor.generate_sdk().into_stream();
    reformat_code(content)
}

fn reformat_code(content: TokenStream) -> String {
    let rustfmt_config = rustfmt_wrapper::config::Config {
        format_strings: Some(true),
        normalize_doc_attributes: Some(true),
        wrap_comments: Some(true),
        ..Default::default()
    };
    space_out_items(rustfmt_wrapper::rustfmt_config(rustfmt_config, content).unwrap()).unwrap()
}

#[track_caller]
fn verify_apis(openapi_file: &str) {
    let mut in_path = PathBuf::from("../sample_openapi");
    in_path.push(openapi_file);
    let openapi_stem = openapi_file.split('.').next().unwrap().replace('-', "_");

    let spec = load_api(in_path);

    // Positional generation.
    let generator = Generator::build(&GenerationSettings::default(), &spec).unwrap();
    let output = generate_formatted(&generator);
    expectorate::assert_contents(
        format!("tests/output/src/{}_positional.rs", openapi_stem),
        &output,
    );

    // Builder generation with derives and patches.
    let generator = Generator::build(
        GenerationSettings::default()
            .with_interface(InterfaceStyle::Builder)
            .with_tag(TagStyle::Merged)
            .map_typespace_settings(|s| s.with_required_trait(TypespaceTrait::JsonSchema))
            .with_patch("Name", TypePatch::default().with_derive("Hash"))
            .with_conversion(
                schemars::schema::SchemaObject {
                    instance_type: Some(schemars::schema::InstanceType::Integer.into()),
                    format: Some("int32".to_string()),
                    ..Default::default()
                },
                "usize",
                [TypeImpl::Display].into_iter(),
            ),
        &spec,
    )
    .unwrap();
    let output = generate_formatted(&generator);
    expectorate::assert_contents(
        format!("tests/output/src/{}_builder.rs", openapi_stem),
        &output,
    );

    // Builder generation with tags.
    let generator = Generator::build(
        GenerationSettings::default()
            .with_interface(InterfaceStyle::Builder)
            .with_cli_bounds("std::clone::Clone")
            .with_tag(TagStyle::Separate),
        &spec,
    )
    .unwrap();
    let output = generate_formatted(&generator);
    expectorate::assert_contents(
        format!("tests/output/src/{}_builder_tagged.rs", openapi_stem),
        &output,
    );

    // CLI generation.
    let tokens = generator
        .generate_cli(&format!("crate::{openapi_stem}_builder"))
        .into_stream();
    let output = reformat_code(tokens);

    expectorate::assert_contents(format!("tests/output/src/{}_cli.rs", openapi_stem), &output);

    // httpmock generation.
    let code = generator
        .generate_httpmock(&format!("crate::{openapi_stem}_builder"))
        .into_stream();

    // TODO pending #368
    let output = rustfmt_wrapper::rustfmt_config(
        rustfmt_wrapper::config::Config {
            format_strings: Some(true),
            ..Default::default()
        },
        code,
    )
    .unwrap();

    let output = progenitor_impl::space_out_items(output).unwrap();
    expectorate::assert_contents(
        format!("tests/output/src/{}_httpmock.rs", openapi_stem),
        &output,
    );
}

#[test]
fn test_keeper() {
    verify_apis("keeper.json");
}

#[test]
fn test_buildomat() {
    verify_apis("buildomat.json");
}

#[test]
fn test_nexus() {
    verify_apis("nexus.json");
}

#[test]
fn test_propolis_server() {
    verify_apis("propolis-server.json");
}

#[test]
fn test_param_override() {
    verify_apis("param-overrides.json");
}

#[test]
fn test_yaml() {
    verify_apis("param-overrides.yaml");
}

#[test]
fn test_param_collision() {
    verify_apis("param-collision.json");
}

#[test]
fn test_cli_gen() {
    verify_apis("cli-gen.json");
}

#[test]
fn test_httpmock_query_array() {
    let spec = load_api("../sample_openapi/httpmock-query-array.yaml");
    let generator = Generator::build(
        GenerationSettings::default().with_interface(InterfaceStyle::Builder),
        &spec,
    )
    .unwrap();
    let mocks = generator.generate_httpmock("crate::httpmock_query_array_builder");
    let client = mocks
        .dependencies()
        .find(|dep| dep.name == "progenitor-client")
        .unwrap();
    assert!(client.features.iter().any(|feature| feature == "httpmock"));
    let sdk = generator.generate_sdk();
    let client = sdk
        .dependencies()
        .find(|dep| dep.name == "progenitor-client")
        .unwrap();
    assert!(!client.features.iter().any(|feature| feature == "httpmock"));
    expectorate::assert_contents(
        "tests/output/src/httpmock_query_array_builder.rs",
        &reformat_code(sdk.into_stream()),
    );
    expectorate::assert_contents(
        "tests/output/src/httpmock_query_array_httpmock.rs",
        &reformat_code(mocks.into_stream()),
    );
}

#[test]
fn test_nexus_with_different_timeout() {
    const OPENAPI_FILE: &'static str = "nexus.json";

    let mut in_path = PathBuf::from("../sample_openapi");
    in_path.push(OPENAPI_FILE);
    let openapi_stem = OPENAPI_FILE.split('.').next().unwrap().replace('-', "_");

    let spec = load_api(in_path);

    let generator =
        Generator::build(GenerationSettings::default().with_timeout(75), &spec).unwrap();
    let output = generate_formatted(&generator);
    expectorate::assert_contents(
        format!("tests/output/src/{}_with_timeout.rs", openapi_stem),
        &output,
    );
}

// With `HooksMode::Expected` the generated code omits the default
// `impl ClientHooks for &Client` and instead checks that the user has
// implemented `ClientHooks` for `Client`.
#[test]
fn test_keeper_hooks_expected() {
    let spec = load_api("../sample_openapi/keeper.json");

    let generator = Generator::build(
        GenerationSettings::default().with_hooks(HooksMode::Expected),
        &spec,
    )
    .unwrap();
    let output = generate_formatted(&generator);
    expectorate::assert_contents("tests/output/src/keeper_hooks_expected.rs", &output);
}

// TODO this file is full of inconsistencies and incorrectly specified types.
// It's an interesting test to consider whether we try to do our best to
// interpret the intent or just fail.
#[ignore]
#[test]
fn test_github() {
    verify_apis("api.github.com.json");
}
