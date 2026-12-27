use crate::{Headers, Method, Response, Result};

/// CORS response headers, applied to a `Headers` or a built `Response`. The default
/// configuration sets nothing.
#[derive(Debug, Clone, Default)]
pub struct Cors {
    credentials: bool,
    max_age: Option<u32>,
    origins: Vec<String>,
    methods: Vec<Method>,
    allowed_headers: Vec<String>,
    exposed_headers: Vec<String>,
}

impl Cors {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_credentials(mut self, credentials: bool) -> Self {
        self.credentials = credentials;
        self
    }

    /// How long a preflight response may be cached, in seconds.
    pub fn with_max_age(mut self, max_age: u32) -> Self {
        self.max_age = Some(max_age);
        self
    }

    pub fn with_origins<S: Into<String>, V: IntoIterator<Item = S>>(mut self, origins: V) -> Self {
        self.origins = origins.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_methods<V: IntoIterator<Item = Method>>(mut self, methods: V) -> Self {
        self.methods = methods.into_iter().collect();
        self
    }

    pub fn with_allowed_headers<S: Into<String>, V: IntoIterator<Item = S>>(
        mut self,
        headers: V,
    ) -> Self {
        self.allowed_headers = headers.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_exposed_headers<S: Into<String>, V: IntoIterator<Item = S>>(
        mut self,
        headers: V,
    ) -> Self {
        self.exposed_headers = headers.into_iter().map(Into::into).collect();
        self
    }

    pub fn apply_headers(&self, headers: &Headers) -> Result<()> {
        for (name, value) in CORS_HEADERS.into_iter().zip(self.header_values()) {
            if let Some(value) = value {
                headers.set(name, value)?;
            }
        }
        Ok(())
    }

    /// The value of each of [`CORS_HEADERS`] that this sets, in that order.
    pub(crate) fn header_values(&self) -> [Option<String>; 6] {
        let list = |values: &[_]| (!values.is_empty()).then(|| join(values));
        [
            self.credentials.then(|| "true".to_owned()),
            self.max_age.map(|max_age| max_age.to_string()),
            list(&self.origins),
            (!self.methods.is_empty()).then(|| join(&self.methods)),
            list(&self.allowed_headers),
            list(&self.exposed_headers),
        ]
    }
}

/// The headers [`Cors`] sets, in the order it sets them; the builder's `cors` snippet in
/// `response.rs` lists them too.
const CORS_HEADERS: [&str; 6] = [
    "Access-Control-Allow-Credentials",
    "Access-Control-Max-Age",
    "Access-Control-Allow-Origin",
    "Access-Control-Allow-Methods",
    "Access-Control-Allow-Headers",
    "Access-Control-Expose-Headers",
];

fn join<S: AsRef<str>>(values: &[S]) -> String {
    values
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(",")
}

impl Response {
    /// Applies `cors` to this response's headers. Fails on an immutable headers guard,
    /// such as a response received from `fetch`.
    pub fn with_cors(self, cors: &Cors) -> Result<Self> {
        cors.apply_headers(&self.headers())?;
        Ok(self)
    }
}
