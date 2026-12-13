// Copyright 2026 Oxide Computer Company

use proc_macro2::TokenStream;

/// Format with the `rustfmt` from the toolchain pinned for these tests.
pub fn rustfmt(config: rustfmt_wrapper::config::Config, content: TokenStream) -> String {
    let toolchain = include_str!("../rustfmt-toolchain/rust-toolchain.toml")
        .lines()
        .find_map(|line| line.strip_prefix("channel = "))
        .unwrap()
        .trim_matches('"');
    match rustfmt_wrapper::rustfmt_toolchain(toolchain, config, content) {
        Ok(output) => output,
        Err(rustfmt_wrapper::Error::NoToolchain(msg)) => panic!(
            "{msg}\n\n\
            These tests use the rustfmt from the toolchain pinned in \
            progenitor-impl/tests/rustfmt-toolchain. To install it:\n\n    \
            (cd progenitor-impl/tests/rustfmt-toolchain && rustup toolchain install)\n"
        ),
        Err(e) => panic!("rustfmt failed: {e:?}"),
    }
}
