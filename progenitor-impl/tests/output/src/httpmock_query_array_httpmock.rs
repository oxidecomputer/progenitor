pub mod operations {
    #![doc = r" [`When`](::httpmock::When) and [`Then`](::httpmock::Then)"]
    #![doc = r" wrappers for each operation. Each can be converted to"]
    #![doc = r" its inner type with a call to `into_inner()`. This can"]
    #![doc = r" be used to explicitly deviate from permitted values."]
    use crate::httpmock_query_array_builder::*;
    pub struct ListWidgetsWhen(::httpmock::When);
    impl ListWidgetsWhen {
        pub fn new(inner: ::httpmock::When) -> Self {
            Self(
                inner
                    .method(::httpmock::Method::GET)
                    .path_matches(regex::Regex::new("^/widgets$").unwrap()),
            )
        }

        pub fn into_inner(self) -> ::httpmock::When {
            self.0
        }

        pub fn label<'a, T>(self, value: T) -> Self
        where
            T: Into<Option<&'a str>>,
        {
            if let Some(value) = value.into() {
                Self(::progenitor_client::httpmock::match_query_param(
                    self.0, "label", &value,
                ))
            } else {
                Self(self.0.query_param_missing("label"))
            }
        }

        pub fn tags(self, value: &::std::vec::Vec<::std::string::String>) -> Self {
            Self(::progenitor_client::httpmock::match_query_param(
                self.0, "tags", &value,
            ))
        }
    }

    pub struct ListWidgetsThen(::httpmock::Then);
    impl ListWidgetsThen {
        pub fn new(inner: ::httpmock::Then) -> Self {
            Self(inner)
        }

        pub fn into_inner(self) -> ::httpmock::Then {
            self.0
        }

        pub fn no_content(self) -> Self {
            Self(self.0.status(204u16))
        }
    }
}

#[doc = r" An extension trait for [`MockServer`](::httpmock::MockServer) that"]
#[doc = r" adds a method for each operation. These are the equivalent of"]
#[doc = r" type-checked [`mock()`](::httpmock::MockServer::mock) calls."]
pub trait MockServerExt {
    fn list_widgets<F>(&self, config_fn: F) -> ::httpmock::Mock<'_>
    where
        F: FnOnce(operations::ListWidgetsWhen, operations::ListWidgetsThen);
}

impl MockServerExt for ::httpmock::MockServer {
    fn list_widgets<F>(&self, config_fn: F) -> ::httpmock::Mock<'_>
    where
        F: FnOnce(operations::ListWidgetsWhen, operations::ListWidgetsThen),
    {
        self.mock(|when, then| {
            config_fn(
                operations::ListWidgetsWhen::new(when),
                operations::ListWidgetsThen::new(then),
            )
        })
    }
}
