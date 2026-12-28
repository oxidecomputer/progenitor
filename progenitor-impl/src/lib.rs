// Copyright 2025 Oxide Computer Company

//! Core implementation for the progenitor OpenAPI client generator.

#![deny(missing_docs)]

use std::collections::{BTreeMap, HashMap, HashSet};

use openapiv3::OpenAPI;
use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;
use thiserror::Error;
use typify::typespace;
use typify::{TypeSpace, TypeSpaceSettings};

use crate::to_schema::ToSchema;

/// The type-generation engine, re-exported so a consumer configuring
/// [`GenerationSettings::map_typespace_settings`] names the same
/// `typespace` this crate was built against.
pub use typify;
pub use typify::CrateVers;
pub use typify::TypeSpaceImpl as TypeImpl;
pub use typify::TypeSpacePatch as TypePatch;
pub use typify::UnknownPolicy;

pub use codespace;

/// The module that generated types are emitted into; every identifier
/// query passes it as the scope.
pub(crate) const TYPES_MOD: &str = "types";

// Ordering keys for items in the generated Codespace.

/// Top level `use` statements.
const USES_KEY: &str = "";
/// The `prelude` module, which re-exports the `Client` and extension traits.
const PRELUDE_KEY: &str = "  prelude";
/// The `types` module, which holds the generated types.
const TYPES_KEY: &str = " types";
/// The `Client` type, its impls, and the operation code.
const CLIENT_KEY: &str = "Client";

mod cli;
mod dependencies;
mod httpmock;
mod method;
mod oas31;
mod template;
mod to_schema;
mod util;

#[allow(missing_docs)]
#[derive(Error, Debug)]
pub enum Error {
    #[error("unexpected value type {0}: {1}")]
    BadValue(String, serde_json::Value),
    #[error("type error {0}")]
    TypeError(#[from] typify::Error),
    #[error("unexpected or unhandled format in the OpenAPI document {0}")]
    UnexpectedFormat(String),
    #[error("invalid operation path {0}")]
    InvalidPath(String),
    #[error("invalid dropshot extension use: {0}")]
    InvalidExtension(String),
    #[error("internal error {0}")]
    InternalError(String),
    #[error("unsupported generation settings: {0}")]
    UnsupportedSettings(String),
}

#[allow(missing_docs)]
pub type Result<T> = std::result::Result<T, Error>;

/// OpenAPI client generator.
pub struct Generator {
    settings: GenerationSettings,
    spec: OpenAPI,
    raw_methods: Vec<method::OperationMethod>,
    /// The finalized type graph; built once, read by every code generator.
    typespace: typespace::Typespace<typify::TypeId>,
}

/// The type graph and operations under construction.
///
/// This is the only phase that inserts types or asks about them before
/// finalization; [`Generator::build`] finalizes it once and keeps the
/// result.
pub(crate) struct Construction {
    pub(crate) type_space: TypeSpace,
}

/// Settings for [Generator].
#[derive(Default, Clone)]
pub struct GenerationSettings {
    interface: InterfaceStyle,
    tag: TagStyle,
    hooks: HooksMode,
    inner_type: Option<TokenStream>,
    pre_hook: Option<TokenStream>,
    pre_hook_async: Option<TokenStream>,
    post_hook: Option<TokenStream>,
    post_hook_async: Option<TokenStream>,
    extra_cli_bounds: Vec<String>,

    /// How generated types are rendered; typify's defaults, adjusted by
    /// map_typespace_settings.
    type_settings: TypeSpaceSettings,
    unknown_crates: UnknownPolicy,
    crates: BTreeMap<String, CrateSpec>,

    patch: HashMap<String, TypePatch>,
    replace: HashMap<String, (String, Vec<TypeImpl>)>,
    convert: Vec<(schemars::schema::SchemaObject, String, Vec<TypeImpl>)>,
    timeout: Option<u64>,
}

#[derive(Debug, Clone)]
struct CrateSpec {
    version: CrateVers,
    rename: Option<String>,
}

/// Style of generated client.
#[derive(Clone, Deserialize, PartialEq, Eq)]
pub enum InterfaceStyle {
    /// Use positional style.
    Positional,
    /// Use builder style.
    Builder,
}

impl Default for InterfaceStyle {
    fn default() -> Self {
        Self::Positional
    }
}

/// Style for using the OpenAPI tags when generating names in the client.
#[derive(Clone, Deserialize)]
pub enum TagStyle {
    /// Merge tags to create names in the generated client.
    Merged,
    /// Use each tag name to create separate names in the generated client.
    Separate,
}

impl Default for TagStyle {
    fn default() -> Self {
        Self::Merged
    }
}

/// Whether the user must implement `progenitor_client::ClientHooks` for the
/// generated `Client`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Default)]
pub enum HooksMode {
    /// Emit `impl ClientHooks<Inner> for &Client {}`; an impl for
    /// `Client` takes precedence via auto-ref specialization. The default.
    #[default]
    Optional,
    /// Emit no default; a manual implementation of `ClientHooks<Inner>` is
    /// required and its absence is a compile error.
    Expected,
}

impl GenerationSettings {
    /// Create new generator settings with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the [InterfaceStyle].
    pub fn with_interface(&mut self, interface: InterfaceStyle) -> &mut Self {
        self.interface = interface;
        self
    }

    /// Set the [TagStyle].
    pub fn with_tag(&mut self, tag: TagStyle) -> &mut Self {
        self.tag = tag;
        self
    }

    /// Set the [HooksMode], i.e. whether the user is required to implement
    /// `progenitor_client::ClientHooks` for the generated `Client`.
    pub fn with_hooks(&mut self, hooks: HooksMode) -> &mut Self {
        self.hooks = hooks;
        self
    }

    /// Client inner type available to `progenitor_client::ClientHooks`
    /// implementations through `self.inner()`.
    pub fn with_inner_type(&mut self, inner_type: TokenStream) -> &mut Self {
        self.inner_type = Some(inner_type);
        self
    }

    /// Hook invoked before issuing the HTTP request.
    /// The signature for the pre hook function should be either
    /// * `pre_hook(&request::Client) -> ()` without an inner type, or
    /// * `pre_hook(&InnerType, &request::Client) -> ()`
    ///   if an inner type was specified using [`with_inner_type()`](Self::with_inner_type).
    #[deprecated(
        since = "0.17.0",
        note = "implement `progenitor_client::ClientHooks::pre` instead"
    )]
    pub fn with_pre_hook(&mut self, pre_hook: TokenStream) -> &mut Self {
        self.pre_hook = Some(pre_hook);
        self
    }

    /// Hook invoked before issuing the HTTP request.
    /// The signature for the pre hook function should be either
    /// * `async pre_hook(&mut request::Client) -> Result<_,E>` without an inner type, or
    /// * `async pre_hook(&InnerType, &mut request::Client) -> Result<_,E>`
    ///   if an inner type was specified using [`with_inner_type()`](Self::with_inner_type).
    ///
    /// Returning an error result will abort the call with
    /// an `Error::PreHookError` (type declared in generated code).
    #[deprecated(
        since = "0.17.0",
        note = "implement `progenitor_client::ClientHooks::pre` instead"
    )]
    pub fn with_pre_hook_async(&mut self, pre_hook: TokenStream) -> &mut Self {
        self.pre_hook_async = Some(pre_hook);
        self
    }

    /// Hook invoked prior to receiving the HTTP response.
    /// The signature for the post hook function should be either
    /// * `post_hook(&Result<reqwest::Response,reqwest::Error>) -> ()` without an inner type, or
    /// * `post_hook(&InnerType, &Result<reqwest::Response,reqwest::Error>) -> ()`
    ///   if an inner type was specified using [`with_inner_type()`](Self::with_inner_type).
    #[deprecated(
        since = "0.17.0",
        note = "implement `progenitor_client::ClientHooks::post` instead"
    )]
    pub fn with_post_hook(&mut self, post_hook: TokenStream) -> &mut Self {
        self.post_hook = Some(post_hook);
        self
    }

    /// Hook invoked prior to receiving the HTTP response.
    /// The signature for the post hook function should be either
    /// * `async post_hook(&Result<reqwest::Response,reqwest::Error>) -> ()` without an innter type, or
    /// * `async post_hook(&InnerType, &Result<reqwest::Response,reqwest::Error>) -> Result<_,E>`
    ///   if an inner type was specified using [`with_inner_type()`](Self::with_inner_type).
    ///
    /// Returning an error result will abort the call with
    /// an `Error::PostHookError` (type declared in generated code).
    #[deprecated(
        since = "0.17.0",
        note = "implement `progenitor_client::ClientHooks::post` instead"
    )]
    pub fn with_post_hook_async(&mut self, post_hook: TokenStream) -> &mut Self {
        self.post_hook_async = Some(post_hook);
        self
    }

    /// Adjust the typespace settings used to generate types.
    pub fn map_typespace_settings<F>(&mut self, f: F) -> &mut Self
    where
        F: FnOnce(typespace::settings::Settings) -> typespace::settings::Settings,
    {
        self.type_settings.map_typespace_settings(f);
        self
    }

    /// Additional trait bounds applied to `CliConfig` methods.
    pub fn with_cli_bounds(&mut self, derive: impl ToString) -> &mut Self {
        self.extra_cli_bounds.push(derive.to_string());
        self
    }

    /// Modify a type with the given name.
    /// See [typify::TypeSpaceSettings::with_patch].
    pub fn with_patch<S: AsRef<str>>(&mut self, type_name: S, patch: &TypePatch) -> &mut Self {
        self.patch
            .insert(type_name.as_ref().to_string(), patch.clone());
        self
    }

    /// Replace a referenced type with a named type.
    /// See [typify::TypeSpaceSettings::with_replacement].
    pub fn with_replacement<TS: ToString, RS: ToString, I: Iterator<Item = TypeImpl>>(
        &mut self,
        type_name: TS,
        replace_name: RS,
        impls: I,
    ) -> &mut Self {
        self.replace.insert(
            type_name.to_string(),
            (replace_name.to_string(), impls.collect()),
        );
        self
    }

    /// Replace a given schema with a named type.
    /// See [typify::TypeSpaceSettings::with_conversion].
    pub fn with_conversion<S: ToString, I: Iterator<Item = TypeImpl>>(
        &mut self,
        schema: schemars::schema::SchemaObject,
        type_name: S,
        impls: I,
    ) -> &mut Self {
        self.convert
            .push((schema, type_name.to_string(), impls.collect()));
        self
    }

    /// Policy regarding crates referenced by the schema extension
    /// `x-rust-type` not explicitly specified via [Self::with_crate].
    /// See [typify::TypeSpaceSettings::with_unknown_crates].
    pub fn with_unknown_crates(&mut self, policy: UnknownPolicy) -> &mut Self {
        self.unknown_crates = policy;
        self
    }

    /// Explicitly named crates whose types may be used during generation
    /// rather than generating new types based on their schemas (base on the
    /// presence of the x-rust-type extension).
    /// See [typify::TypeSpaceSettings::with_crate].
    pub fn with_crate<S1: ToString>(
        &mut self,
        crate_name: S1,
        version: CrateVers,
        rename: Option<&String>,
    ) -> &mut Self {
        self.crates.insert(
            crate_name.to_string(),
            CrateSpec {
                version,
                rename: rename.cloned(),
            },
        );
        self
    }

    /// Set the underlying reqwest client's timeout
    pub fn with_timeout(&mut self, timeout: u64) -> &mut Self {
        self.timeout = Some(timeout);
        self
    }
}

impl Generator {
    /// Build a generator from settings and an OpenAPI document.
    pub fn build(settings: &GenerationSettings, spec: &OpenAPI) -> Result<Self> {
        if matches!(
            (&settings.interface, &settings.tag),
            (InterfaceStyle::Positional, TagStyle::Separate)
        ) {
            return Err(Error::UnsupportedSettings(
                "positional arguments with separate tags".to_string(),
            ));
        }

        // The interface style decides whether types carry builders, so it
        // is applied after anything the consumer set.
        let mut type_settings = settings.type_settings.clone();
        type_settings.map_typespace_settings(|typespace| {
            typespace.with_struct_builder(settings.interface == InterfaceStyle::Builder)
        });

        // Control use of crates found in x-rust-type extension
        type_settings.with_unknown_crates(settings.unknown_crates);
        settings
            .crates
            .iter()
            .for_each(|(crate_name, CrateSpec { version, rename })| {
                type_settings.with_crate(crate_name, version.clone(), rename.as_ref());
            });

        // Adjust generation by type, name, or schema.
        settings.patch.iter().for_each(|(type_name, patch)| {
            type_settings.with_patch(type_name, patch);
        });
        settings
            .replace
            .iter()
            .for_each(|(type_name, (replace_name, impls))| {
                type_settings.with_replacement(type_name, replace_name, impls.iter().cloned());
            });
        settings
            .convert
            .iter()
            .for_each(|(schema, type_name, impls)| {
                type_settings.with_conversion(schema.clone(), type_name, impls.iter().cloned());
            });

        let mut construction = Construction {
            type_space: TypeSpace::new(&type_settings),
        };
        let raw_methods = construction.construct(spec)?;

        Ok(Self {
            settings: settings.clone(),
            spec: spec.clone(),
            raw_methods,
            typespace: construction.type_space.to_typespace()?,
        })
    }
}

impl Construction {
    /// Walk the document: validate it, convert its component schemas,
    /// and process every operation, inserting types as they are met.
    fn construct(&mut self, spec: &OpenAPI) -> Result<Vec<method::OperationMethod>> {
        validate_openapi(spec)?;

        // Convert our components dictionary to schemars
        let schemas = spec.components.iter().flat_map(|components| {
            components
                .schemas
                .iter()
                .map(|(name, ref_or_schema)| (name.clone(), ref_or_schema.to_schema()))
        });

        self.type_space.add_ref_types(schemas)?;

        spec.paths
            .iter()
            .flat_map(|(path, ref_or_item)| {
                // Exclude externally defined path items.
                let item = ref_or_item.as_item().unwrap();
                item.iter().map(move |(method, operation)| {
                    (path.as_str(), method, operation, &item.parameters)
                })
            })
            .map(|(path, method, operation, path_parameters)| {
                self.process_operation(operation, &spec.components, path, method, path_parameters)
            })
            .collect()
    }
}

impl Generator {
    /// Generate the SDK as a structured [codespace::Codespace].
    ///
    /// The root module holds the client items, including the inline `prelude`
    /// module. Submodules hold the generated types (`types`) and, for the
    /// builder interface, the operation builders (`builder`).
    ///
    /// The codespace tracks dependencies of the generated SDK; see
    /// [`codespace::Codespace::dependencies`].
    pub fn generate_sdk(&self) -> codespace::Codespace {
        let mut cs = codespace::Codespace::default();

        // Re-export types that are used by the public interface of Client.
        // The allow(unused_imports) on the `pub use` is necessary with Rust
        // 1.76+, in case the generated file is not at the top level of the
        // crate.
        cs.add_item(
            USES_KEY,
            quote! {
                #[allow(unused_imports)]
                pub use progenitor_client::{
                    ByteStream,
                    ClientInfo,
                    Error,
                    ResponseValue,
                };
                #[allow(unused_imports)]
                use progenitor_client::{
                    encode_path,
                    ClientHooks,
                    OperationInfo,
                    QueryParam,
                    RequestBuilderExt,
                };
            },
        );
        self.sdk_client(&mut cs);
        self.sdk_operations(&mut cs);

        let types = cs
            .add_mod_from_codespace("types", self.typespace().to_codespace())
            .expect("no dependencies are registered before the types, so none conflict");
        types.add_docs(" Types used as operation parameters and responses.");
        types.add_attr(quote! { allow(clippy::all) });
        cs.get_root_mod().set_mod_key("types", TYPES_KEY);

        dependencies::register(&mut cs, ["progenitor-client", "reqwest"]);

        if self
            .raw_methods
            .iter()
            .any(|method| method.dropshot_paginated.is_some())
        {
            dependencies::register(&mut cs, ["futures"]);
        }
        if self
            .raw_methods
            .iter()
            .any(|method| method.dropshot_websocket)
        {
            dependencies::register(&mut cs, ["base64", "rand"]);
        }

        cs
    }

    /// Add the operation code for the configured interface and tag styles.
    fn sdk_operations(&self, cs: &mut codespace::Codespace) {
        let raw_methods = &self.raw_methods;
        let has_inner = self.settings.inner_type.is_some();
        match (&self.settings.interface, &self.settings.tag) {
            (InterfaceStyle::Positional, TagStyle::Merged) => {
                self.sdk_positional_merged(cs, raw_methods, has_inner)
            }
            // Refused by Generator::build.
            (InterfaceStyle::Positional, TagStyle::Separate) => unreachable!(),
            (InterfaceStyle::Builder, TagStyle::Merged) => {
                self.sdk_builder_merged(cs, raw_methods, has_inner)
            }
            (InterfaceStyle::Builder, TagStyle::Separate) => {
                let tag_info = self
                    .spec
                    .tags
                    .iter()
                    .map(|tag| (&tag.name, tag))
                    .collect::<BTreeMap<_, _>>();
                self.sdk_builder_separate(cs, raw_methods, tag_info, has_inner)
            }
        }
    }

    /// Add the `Client` type and its impls.
    fn sdk_client(&self, cs: &mut codespace::Codespace) {
        let (inner_type, inner_fn_value) = match self.settings.inner_type.as_ref() {
            Some(inner_type) => (inner_type.clone(), quote! { &self.inner }),
            None => (quote! { () }, quote! { &() }),
        };

        let inner_property = self.settings.inner_type.as_ref().map(|inner| {
            quote! {
                pub (crate) inner: #inner,
            }
        });
        let inner_parameter = self.settings.inner_type.as_ref().map(|inner| {
            quote! {
                inner: #inner,
            }
        });
        let inner_value = self.settings.inner_type.as_ref().map(|_| {
            quote! {
                inner
            }
        });
        let client_timeout = self.settings.timeout.unwrap_or(15);

        let client_docstring = {
            let mut s = format!("Client for {}", self.spec.info.title);

            if let Some(ss) = &self.spec.info.description {
                s.push_str("\n\n");
                s.push_str(ss);
            }
            if let Some(ss) = &self.spec.info.terms_of_service {
                s.push_str("\n\n");
                s.push_str(ss);
            }

            s.push_str(&format!("\n\nVersion: {}", &self.spec.info.version));

            s
        };

        let version_str = &self.spec.info.version;

        let client_hooks = match self.settings.hooks {
            HooksMode::Optional => quote! {
                impl ClientHooks<#inner_type> for &Client {}
            },
            // The user must implement `ClientHooks<Inner>` for `Client`. Check
            // that bound here so that a missing implementation is reported as
            // a single, clear error rather than as a missing method at every
            // call site in the generated code.
            HooksMode::Expected => quote! {
                const _: () = {
                    #[allow(dead_code)]
                    fn assert_client_hooks() where Client: ClientHooks<#inner_type> {}
                };
            },
        };

        let client = quote! {
            #[derive(Clone, Debug)]
            #[doc = #client_docstring]
            pub struct Client {
                pub(crate) baseurl: String,
                pub(crate) client: reqwest::Client,
                #inner_property
            }

            impl Client {
                /// Create a new client.
                ///
                /// `baseurl` is the base URL provided to the internal
                /// `reqwest::Client`, and should include a scheme and hostname,
                /// as well as port and a path stem if applicable.
                ///
                /// Returns an error if the `reqwest::Client` cannot be built,
                /// for example when the TLS backend fails to initialize.
                pub fn new(
                    baseurl: &str,
                    #inner_parameter
                ) -> Result<Self, reqwest::Error> {
                    #[cfg(not(target_arch = "wasm32"))]
                    let client = {
                        let dur = ::std::time::Duration::from_secs(#client_timeout);

                        reqwest::ClientBuilder::new()
                            .connect_timeout(dur)
                            .timeout(dur)
                    };

                    #[cfg(target_arch = "wasm32")]
                    let client = reqwest::ClientBuilder::new();

                    Ok(Self::new_with_client(baseurl, client.build()?, #inner_value))
                }

                /// Construct a new client with an existing `reqwest::Client`,
                /// allowing more control over its configuration.
                ///
                /// `baseurl` is the base URL provided to the internal
                /// `reqwest::Client`, and should include a scheme and hostname,
                /// as well as port and a path stem if applicable.
                pub fn new_with_client(
                    baseurl: &str,
                    client: reqwest::Client,
                    #inner_parameter
                ) -> Self {
                    Self {
                        baseurl: baseurl.to_string(),
                        client,
                        #inner_value
                    }
                }
            }

            impl ClientInfo<#inner_type> for Client {
                fn api_version() -> &'static str {
                    #version_str
                }

                fn baseurl(&self) -> &str {
                    self.baseurl.as_str()
                }

                fn client(&self) -> &reqwest::Client {
                    &self.client
                }

                fn inner(&self) -> &#inner_type {
                    #inner_fn_value
                }
            }

            #client_hooks
        };

        cs.add_item(CLIENT_KEY, client);
    }

    fn sdk_positional_merged(
        &self,
        cs: &mut codespace::Codespace,
        input_methods: &[method::OperationMethod],
        has_inner: bool,
    ) {
        let methods = input_methods
            .iter()
            .map(|method| self.positional_method(method, has_inner))
            .collect::<Vec<_>>();

        cs.add_item(
            CLIENT_KEY,
            quote! {
                #[allow(clippy::all)]
                impl Client {
                    #(#methods)*
                }
            },
        );

        // The allow(unused_imports) on the `pub use` is necessary with Rust
        // 1.76+, in case the generated file is not at the top level of the
        // crate.
        cs.add_item(
            PRELUDE_KEY,
            quote! {
                /// Items consumers will typically use such as the Client.
                pub mod prelude {
                    #[allow(unused_imports)]
                    pub use super::Client;
                }
            },
        );
    }

    fn sdk_builder_merged(
        &self,
        cs: &mut codespace::Codespace,
        input_methods: &[method::OperationMethod],
        has_inner: bool,
    ) {
        let builder_struct = input_methods
            .iter()
            .map(|method| self.builder_struct(method, TagStyle::Merged, has_inner))
            .collect::<Vec<_>>();

        let builder_methods = input_methods
            .iter()
            .map(|method| self.builder_impl(method))
            .collect::<Vec<_>>();

        cs.add_item(
            CLIENT_KEY,
            quote! {
                impl Client {
                    #(#builder_methods)*
                }
            },
        );
        Self::add_builder_mod(cs, builder_struct);
        cs.add_item(
            PRELUDE_KEY,
            quote! {
                /// Items consumers will typically use such as the Client.
                pub mod prelude {
                    pub use self::super::Client;
                }
            },
        );
    }

    /// Add the `builder` module to the root: the operation builder types
    /// with the `use` items they need from the root.
    fn add_builder_mod(cs: &mut codespace::Codespace, builder_struct: Vec<TokenStream>) {
        let mut builder = codespace::Mod::default();
        builder.add_docs(" Types for composing operation parameters.");
        builder.add_attr(quote! { allow(clippy::all) });
        builder.add_item(
            "",
            quote! {
                use super::types;
                #[allow(unused_imports)]
                use super::{
                    encode_path,
                    ByteStream,
                    ClientInfo,
                    ClientHooks,
                    Error,
                    OperationInfo,
                    QueryParam,
                    RequestBuilderExt,
                    ResponseValue,
                };

                #(#builder_struct)*
            },
        );
        cs.add_mod("builder", builder);
        // The builders follow the client, as they did when the module was
        // inline.
        cs.get_root_mod().set_mod_key("builder", CLIENT_KEY);
    }

    fn sdk_builder_separate(
        &self,
        cs: &mut codespace::Codespace,
        input_methods: &[method::OperationMethod],
        tag_info: BTreeMap<&String, &openapiv3::Tag>,
        has_inner: bool,
    ) {
        let builder_struct = input_methods
            .iter()
            .map(|method| self.builder_struct(method, TagStyle::Separate, has_inner))
            .collect::<Vec<_>>();

        let (traits_and_impls, trait_preludes) = self.builder_tags(input_methods, &tag_info);

        cs.add_item(CLIENT_KEY, traits_and_impls);
        Self::add_builder_mod(cs, builder_struct);

        // The allow(unused_imports) on the `pub use` is necessary with Rust
        // 1.76+, in case the generated file is not at the top level of the
        // crate.
        cs.add_item(
            PRELUDE_KEY,
            quote! {
                /// Items consumers will typically use such as the Client and
                /// extension traits.
                pub mod prelude {
                    #[allow(unused_imports)]
                    pub use super::Client;
                    #trait_preludes
                }
            },
        );
    }

    /// The finalized type graph, built once by [`Generator::build`].
    pub fn typespace(&self) -> &typespace::Typespace<typify::TypeId> {
        &self.typespace
    }
}

/// Add newlines after end-braces at <= two levels of indentation.
pub fn space_out_items(content: String) -> Result<String> {
    Ok(if cfg!(not(windows)) {
        let regex = regex::Regex::new(r#"(\n\s*})(\n\s{0,8}[^} ])"#).unwrap();
        regex.replace_all(&content, "$1\n$2").to_string()
    } else {
        let regex = regex::Regex::new(r#"(\n\s*})(\r\n\s{0,8}[^} ])"#).unwrap();
        regex.replace_all(&content, "$1\r\n$2").to_string()
    })
}

/// Parse an OpenAPI 3.0.x or 3.1.x document from JSON or YAML.
///
/// A 3.1 document is converted to the equivalent 3.0 document. JSON Schema
/// constraints that OpenAPI 3.0 can't express, such as `if` or
/// `patternProperties`, are dropped: the generated types may accept values
/// that the original schema would reject.
pub fn load_openapi(contents: &[u8]) -> Result<OpenAPI> {
    #[derive(Deserialize)]
    struct Header {
        openapi: String,
    }

    fn parse<T: serde::de::DeserializeOwned>(contents: &[u8]) -> Result<T> {
        serde_json::from_slice(contents)
            .or_else(|_| serde_yaml::from_slice(contents))
            .map_err(|e| Error::UnexpectedFormat(e.to_string()))
    }

    let is_31 =
        parse::<Header>(contents).is_ok_and(|header| header.openapi.trim().starts_with("3.1."));
    if !is_31 {
        return parse(contents);
    }

    // YAML may have non-string keys, such as response codes, that become
    // strings when converted to JSON.
    let mut document = serde_json::to_value(parse::<serde_yaml::Value>(contents)?)
        .map_err(|e| Error::UnexpectedFormat(e.to_string()))?;
    oas31::convert_document(&mut document);
    serde_json::from_value(document).map_err(|e| Error::UnexpectedFormat(e.to_string()))
}

fn validate_openapi_spec_version(spec_version: &str) -> Result<()> {
    // Generation consumes OAS 3.0.x; load_openapi() converts 3.1.x to it.
    if spec_version.trim().starts_with("3.0.") {
        Ok(())
    } else if spec_version.trim().starts_with("3.1.") {
        Err(Error::UnexpectedFormat(format!(
            "version {} must be loaded with load_openapi()",
            spec_version
        )))
    } else {
        Err(Error::UnexpectedFormat(format!(
            "invalid version: {}",
            spec_version
        )))
    }
}

/// Do some very basic checks of the OpenAPI documents.
pub fn validate_openapi(spec: &OpenAPI) -> Result<()> {
    validate_openapi_spec_version(spec.openapi.as_str())?;

    let mut opids = HashSet::new();
    spec.paths.paths.iter().try_for_each(|p| {
        match p.1 {
            openapiv3::ReferenceOr::Reference { reference: _ } => Err(Error::UnexpectedFormat(
                format!("path {} uses reference, unsupported", p.0,),
            )),
            openapiv3::ReferenceOr::Item(item) => {
                // Make sure every operation has an operation ID, and that each
                // operation ID is only used once in the document.
                item.iter().try_for_each(|(_, o)| {
                    if let Some(oid) = o.operation_id.as_ref() {
                        if !opids.insert(oid.to_string()) {
                            return Err(Error::UnexpectedFormat(format!(
                                "duplicate operation ID: {}",
                                oid,
                            )));
                        }
                    } else {
                        return Err(Error::UnexpectedFormat(format!(
                            "path {} is missing operation ID",
                            p.0,
                        )));
                    }
                    Ok(())
                })
            }
        }
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{Error, load_openapi, validate_openapi_spec_version};

    #[test]
    fn test_bad_value() {
        assert_eq!(
            Error::BadValue("nope".to_string(), json! { "nope"},).to_string(),
            "unexpected value type nope: \"nope\"",
        );
    }

    #[test]
    fn test_type_error() {
        assert_eq!(
            Error::UnexpectedFormat("nope".to_string()).to_string(),
            "unexpected or unhandled format in the OpenAPI document nope",
        );
    }

    #[test]
    fn test_invalid_path() {
        assert_eq!(
            Error::InvalidPath("nope".to_string()).to_string(),
            "invalid operation path nope",
        );
    }

    #[test]
    fn test_internal_error() {
        assert_eq!(
            Error::InternalError("nope".to_string()).to_string(),
            "internal error nope",
        );
    }

    #[test]
    fn test_validate_openapi_spec_version() {
        assert!(validate_openapi_spec_version("3.0.0").is_ok());
        assert!(validate_openapi_spec_version("3.0.1").is_ok());
        assert!(validate_openapi_spec_version("3.0.4").is_ok());
        assert!(validate_openapi_spec_version("3.0.5-draft").is_ok());
        assert_eq!(
            validate_openapi_spec_version("3.1.0")
                .unwrap_err()
                .to_string(),
            "unexpected or unhandled format in the OpenAPI document \
             version 3.1.0 must be loaded with load_openapi()"
        );
        assert_eq!(
            validate_openapi_spec_version("2.0")
                .unwrap_err()
                .to_string(),
            "unexpected or unhandled format in the OpenAPI document invalid version: 2.0"
        );
    }

    #[test]
    fn test_load_openapi() {
        let yaml = |version| {
            format!(
                "openapi: {version}\n\
                 info: {{ title: t, version: v }}\n\
                 paths: {{ /a: {{ get: {{ responses: {{ 200: {{ description: ok }} }} }} }} }}\n"
            )
        };
        let v30 = load_openapi(yaml("3.0.3").as_bytes()).unwrap();
        let v31 = load_openapi(yaml("3.1.0").as_bytes()).unwrap();
        assert_eq!(v30, v31);
        assert!(load_openapi(b"{").is_err());
    }
}
