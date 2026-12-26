//! Requests to AWS, without its SDK: signatures, retries, the event stream of Bedrock, and the
//! search for credentials. The order, the settings and the error texts are those of the AWS SDK for
//! Rust, which kiss used before.

mod credentials;
pub(crate) mod event_stream;
mod metadata;
mod profiles;
mod sign;
mod sso;

pub(crate) use credentials::{Authorization, authorize};
pub(crate) use sign::Signer;

use crate::environment::Environment;
use bytes::Bytes;
use kiss_net::{Client, Method, Response, StatusCode};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::LazyLock;
use std::time::Duration;

/// A pair of keys, and the token of a temporary pair. A pair without an end has an empty one.
#[derive(Clone, PartialEq)]
pub(crate) struct Keys {
    pub id: String,
    pub secret: String,
    pub token: String,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// How long the SDK waits for a connection to a service.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(3100);

/// Like [`http_client`](crate::stream::http_client), with the limits of the SDK, which follows no
/// redirect.
pub(crate) fn client() -> &'static Client {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| {
        kiss_net::client()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(kiss_net::redirect::Policy::none())
            .build()
            .expect("the settings of the client are valid")
    });
    &CLIENT
}

/// One request to a service.
pub(crate) struct Call {
    pub method: Method,
    /// The address of the service, without a slash at its end.
    pub endpoint: String,
    /// The rest of the address, with its query.
    pub path: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Bytes,
    /// Without one the request goes out unsigned.
    pub signer: Option<Signer>,
    pub errors: ErrorForm,
}

/// How a service words its errors.
#[derive(Clone, Copy)]
pub(crate) enum ErrorForm {
    /// JSON, with the exceptions that the operation declares.
    Json(&'static [&'static str]),
    /// The XML of the Security Token Service.
    Xml,
}

/// Why a call has no result.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CallError {
    #[error("dispatch failure: {0}")]
    Dispatch(DispatchError),
    #[error("{0}")]
    Refused(String),
}

/// Why no reply came.
#[derive(Debug)]
pub(crate) struct DispatchError {
    kind: &'static str,
    /// What happened on the connection.
    cause: String,
}

impl DispatchError {
    /// `connect_timeout` is the limit that an error of time met.
    fn new(error: &kiss_net::Error, connect_timeout: Duration) -> Self {
        if error.is_timeout() {
            return Self {
                kind: "timeout",
                cause: format!(
                    "client error (Connect): HTTP connect timeout occurred after {connect_timeout:?}: timed out"
                ),
            };
        }
        Self {
            kind: if error.is_connect() {
                "io error"
            } else {
                "other"
            },
            cause: std::error::Error::source(error)
                .map_or_else(|| error.to_string(), crate::api::with_causes),
        }
    }

    fn read_timeout(limit: Duration) -> Self {
        Self {
            kind: "timeout",
            cause: format!("HTTP read timeout occurred after {limit:?}: timed out"),
        }
    }

    /// The text below another error, where the SDK leaves out a kind that says nothing.
    pub fn as_cause(&self) -> String {
        match self.kind {
            "other" => self.cause.clone(),
            kind => format!("{kind}: {}", self.cause),
        }
    }
}

impl fmt::Display for DispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.cause)
    }
}

impl Call {
    /// Answers a reply with a status of success. A passing failure is tried again, twice at most.
    pub async fn send(&self) -> Result<Response, CallError> {
        const ATTEMPTS: u32 = 3;
        let mut attempt = 1;
        loop {
            let (error, passing) = match self.send_once().await {
                Ok(response) => return Ok(response),
                Err(failure) => failure,
            };
            if !passing || attempt == ATTEMPTS {
                return Err(error);
            }
            back_off(attempt).await;
            attempt += 1;
        }
    }

    /// The error comes with whether another attempt can help.
    async fn send_once(&self) -> Result<Response, (CallError, bool)> {
        // An address that must be corrected first, such as one with a blank, is refused.
        let url = format!("{}{}", self.endpoint, self.path);
        let is_uri = url.parse::<http::Uri>().is_ok();
        let Some(url) = kiss_net::Url::parse(&url).ok().filter(|_| is_uri) else {
            let cause = format!(
                "failed to apply endpoint `{}`: endpoint is not a valid URI",
                self.endpoint
            );
            let kind = "other";
            return Err((CallError::Dispatch(DispatchError { kind, cause }), false));
        };
        let mut headers = self.headers.clone();
        if let Some(signer) = &self.signer {
            let date = jiff::Timestamp::now()
                .strftime("%Y%m%dT%H%M%SZ")
                .to_string();
            let method = self.method.as_str();
            signer.sign(method, &url, &mut headers, &self.body, &date);
        }
        let mut request = client().request(self.method.clone(), url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if self.method != Method::GET {
            request = request.body(self.body.clone());
        }
        let response = request.send().await.map_err(|error| {
            let error = DispatchError::new(&error, CONNECT_TIMEOUT);
            (CallError::Dispatch(error), true)
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let header = |name| {
            let value = response.headers().get(name)?.to_str().ok()?;
            Some(value.to_owned())
        };
        let kind = header("x-amzn-errortype").unwrap_or_default();
        let request_id = header("x-amzn-requestid").or_else(|| header("x-amz-request-id"));
        let body = response.text().await.unwrap_or_default();
        let (error, lead) = match self.errors {
            ErrorForm::Json(declared) => (
                ServiceError::from_json(&kind, &body, declared),
                "response error",
            ),
            ErrorForm::Xml => (
                ServiceError::from_xml(&body),
                "service error: unhandled error",
            ),
        };
        let (text, is_busy) = match error {
            Ok(error) => (error.text(request_id.as_deref()), error.is_passing()),
            Err(why) => (format!("{lead}: {why}"), false),
        };
        let passing = is_busy
            || matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::INTERNAL_SERVER_ERROR
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            );
        Err((CallError::Refused(text), passing))
    }
}

/// Waits before the next attempt: a random part of 1 s, 2 s, 4 s and so on.
async fn back_off(attempt: u32) {
    let limit = Duration::from_secs(1 << (attempt - 1));
    tokio::time::sleep(limit.mul_f64(rand::random())).await;
}

/// What the reply of a refused request says.
#[derive(Default)]
struct ServiceError {
    code: String,
    message: Option<String>,
    /// The name of an exception that the operation declares.
    declared: Option<&'static str>,
    /// A member has a wrong type, which counts only for a declared exception.
    mistyped: Option<&'static str>,
}

impl ServiceError {
    /// Reads the JSON form, or says why the body is not in it. `kind` is the header that names the
    /// error.
    fn from_json(kind: &str, body: &str, declared: &[&'static str]) -> Result<Self, String> {
        // The name in `prefix#Name:http://more`.
        let name = |raw: &str| {
            let raw = raw.split_once('#').map_or(raw, |(_, name)| name);
            raw.split(':').next().unwrap_or_default().to_owned()
        };
        let mut error = Self {
            code: name(kind),
            ..Self::default()
        };
        let members = match serde_json::from_str(body) {
            Ok(Value::Object(members)) => members,
            Ok(_) => {
                error.mistyped = Some("type mismatch: expected object");
                Map::new()
            }
            Err(_) if body.trim().is_empty() => Map::new(),
            Err(_) if body.starts_with('{') => {
                return Err(
                    "invalid input: expected object key or end of object in error body".into(),
                );
            }
            Err(_) => {
                return Err(format!(
                    "invalid input: malformed JSON error body: {}",
                    unexpected_token(body)
                ));
            }
        };
        for (key, value) in &members {
            if key.eq_ignore_ascii_case("message") || key == "errorMessage" {
                match value {
                    Value::String(text) => error.message = Some(text.clone()),
                    Value::Null => {}
                    _ => error.mistyped = Some("type mismatch: expected string"),
                }
            }
        }
        for key in ["code", "__type"] {
            if error.code.is_empty()
                && let Some(text) = members.get(key).and_then(Value::as_str)
            {
                error.code = name(text);
            }
        }
        error.declared = declared.iter().find(|name| **name == error.code).copied();
        Ok(error)
    }

    /// Reads the XML form, or says why the body is not in it.
    fn from_xml(body: &str) -> Result<Self, String> {
        if !body.contains('<') {
            return Err(NO_XML.into());
        }
        let code = xml_text(body, "Code").unwrap_or_default();
        let declared = match code.as_str() {
            "ExpiredTokenException" => Some("ExpiredTokenException"),
            "IDPCommunicationError" => {
                Some("IdpCommunicationErrorException [IDPCommunicationErrorException]")
            }
            "IDPRejectedClaim" => Some("IdpRejectedClaimException [IDPRejectedClaimException]"),
            "InvalidIdentityToken" => Some("InvalidIdentityTokenException"),
            "MalformedPolicyDocument" => Some("MalformedPolicyDocumentException"),
            "PackedPolicyTooLarge" => Some("PackedPolicyTooLargeException"),
            "RegionDisabledException" => Some("RegionDisabledException"),
            _ => None,
        };
        Ok(Self {
            code,
            message: xml_text(body, "Message"),
            declared,
            mistyped: None,
        })
    }

    /// Whether the error goes away with time.
    fn is_passing(&self) -> bool {
        matches!(
            self.code.as_str(),
            "BandwidthLimitExceeded"
                | "EC2ThrottledException"
                | "LimitExceededException"
                | "ModelNotReadyException"
                | "PriorRequestNotComplete"
                | "ProvisionedThroughputExceededException"
                | "RequestLimitExceeded"
                | "RequestThrottled"
                | "RequestThrottledException"
                | "RequestTimeout"
                | "RequestTimeoutException"
                | "SlowDown"
                | "ThrottledException"
                | "Throttling"
                | "ThrottlingException"
                | "TooManyRequestsException"
                | "TransactionInProgressException"
        )
    }

    fn text(&self, request_id: Option<&str>) -> String {
        if let Some(name) = self.declared {
            return match (&self.message, self.mistyped) {
                (_, Some(why)) => format!("response error: {why}"),
                (Some(message), None) => format!("service error: {name}: {message}"),
                (None, None) => format!("service error: {name}"),
            };
        }
        let detail = self.detail(request_id);
        if self.code.is_empty() {
            return format!("response error: unhandled error: {detail}");
        }
        format!("service error: unhandled error ({}): {detail}", self.code)
    }

    /// `Error { code: "...", message: "..." }`, with the members that are there.
    fn detail(&self, request_id: Option<&str>) -> String {
        let members = [
            (
                "code",
                Some(self.code.as_str()).filter(|code| !code.is_empty()),
            ),
            ("message", self.message.as_deref()),
            ("aws_request_id", request_id),
        ];
        let known: Vec<String> = members
            .into_iter()
            .filter_map(|(name, value)| Some(format!("{name}: {:?}", value?)))
            .collect();
        if known.is_empty() {
            return "Error".into();
        }
        format!("Error {{ {} }}", known.join(", "))
    }
}

/// The text of an exception in an event stream. `name` is there when the operation declares the
/// `kind`.
pub(crate) fn exception_text(kind: &str, name: Option<&'static str>, body: &str) -> String {
    match ServiceError::from_json(name.unwrap_or_default(), body, name.as_slice()) {
        Err(why) => format!("service error: unhandled error: {why}"),
        Ok(ServiceError {
            declared: Some(_),
            mistyped: Some(why),
            ..
        }) => format!(
            "response error: failed to unmarshall message: failed to unmarshall {kind}: {why}"
        ),
        Ok(error) if error.declared.is_none() && error.code.is_empty() => {
            format!("service error: unhandled error: {}", error.detail(None))
        }
        Ok(error) => error.text(None),
    }
}

/// What the SDK says about a reply that must be XML and is not.
const NO_XML: &str = "error parsing XML: no root element";

/// What the SDK says about a text that does not start as JSON does.
fn unexpected_token(text: &str) -> String {
    let first = text.trim_start().chars().next().unwrap_or_default();
    format!(
        r#"Error at offset 0: unexpected token '{first}'. Expected one of '{{', '[', '"', 'null', 'true', 'false', <number>"#
    )
}

/// The text of the first element `name` of an XML reply, with its entities resolved.
fn xml_text(xml: &str, name: &str) -> Option<String> {
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    let (raw, _) = rest.split_once(&format!("</{name}>"))?;
    let entities = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#34;", "\""),
        ("&apos;", "'"),
        ("&#39;", "'"),
        ("&#xA;", "\n"),
        ("&amp;", "&"),
    ];
    Some(
        entities
            .iter()
            .fold(raw.to_owned(), |text, (entity, plain)| {
                text.replace(entity, plain)
            }),
    )
}

/// `text` in a path or a form. Only the unreserved characters of RFC 3986 stay.
pub(crate) fn encoded(text: &str) -> String {
    const RESERVED: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(text, RESERVED).to_string()
}

/// The address of a service, which a variable can replace. `name` is its name in that variable, and
/// `host` the first part of its own address.
pub(crate) fn endpoint(env: &Environment, name: &str, host: &str, region: &str) -> String {
    let own = env
        .filled(&format!("AWS_ENDPOINT_URL_{name}"))
        .or_else(|| env.filled("AWS_ENDPOINT_URL"));
    if let Some(url) = own {
        return url.trim_end_matches('/').to_owned();
    }
    let domain = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("https://{host}.{region}.{domain}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_request_names_its_error_as_the_sdk_does() {
        let text = |kind: &str, body: &str| {
            let declared = &["ValidationException"];
            match ServiceError::from_json(kind, body, declared) {
                Ok(error) => error.text(Some("r-1")),
                Err(why) => why,
            }
        };
        assert_eq!(
            text("x#ValidationException:http://y", r#"{"Message":"no"}"#),
            "service error: ValidationException: no"
        );
        assert_eq!(
            text("", r#"{"__type":"y#Odd","message":"say \"no\""}"#),
            r#"service error: unhandled error (Odd): Error { code: "Odd", message: "say \"no\"", aws_request_id: "r-1" }"#
        );
        assert_eq!(
            text("", ""),
            r#"response error: unhandled error: Error { aws_request_id: "r-1" }"#
        );
        assert_eq!(
            text("ValidationException", r#"{"message":5}"#),
            "response error: type mismatch: expected string"
        );
        assert_eq!(
            text("", "plain"),
            r#"invalid input: malformed JSON error body: Error at offset 0: unexpected token 'p'. Expected one of '{', '[', '"', 'null', 'true', 'false', <number>"#
        );
        let xml = "<Error><Code>IDPRejectedClaim</Code><Message>a &lt; &amp;lt;</Message></Error>";
        assert_eq!(
            ServiceError::from_xml(xml).unwrap().text(None),
            "service error: IdpRejectedClaimException [IDPRejectedClaimException]: a < &lt;"
        );
    }

    #[test]
    fn an_exception_in_a_stream_names_itself() {
        let text = |name, body| exception_text("throttlingException", name, body);
        assert_eq!(
            text(Some("ThrottlingException"), r#"{"message":"slow"}"#),
            "service error: ThrottlingException: slow"
        );
        assert_eq!(
            text(None, r#"{"message":"slow"}"#),
            r#"service error: unhandled error: Error { message: "slow" }"#
        );
        assert_eq!(text(None, "{}"), "service error: unhandled error: Error");
        assert_eq!(
            text(Some("ThrottlingException"), r#"{"message":1}"#),
            "response error: failed to unmarshall message: failed to unmarshall throttlingException: type mismatch: expected string"
        );
    }

    #[test]
    fn keys_do_not_show_their_secrets() {
        let keys = Keys {
            id: "AKID".into(),
            secret: "hidden".into(),
            token: "hidden".into(),
        };
        assert_eq!(format!("{keys:?}"), r#"Keys { id: "AKID", .. }"#);
    }

    #[test]
    fn variables_replace_the_address_of_a_service() {
        let mut env = Environment::default();
        let sts = |env: &Environment, region| endpoint(env, "STS", "sts", region);
        assert_eq!(
            sts(&env, "eu-west-1"),
            "https://sts.eu-west-1.amazonaws.com"
        );
        assert_eq!(
            sts(&env, "cn-north-1"),
            "https://sts.cn-north-1.amazonaws.com.cn"
        );
        env.vars
            .insert("AWS_ENDPOINT_URL".into(), "http://all/".into());
        assert_eq!(sts(&env, "eu-west-1"), "http://all");
        env.vars
            .insert("AWS_ENDPOINT_URL_STS".into(), "http://sts".into());
        assert_eq!(sts(&env, "eu-west-1"), "http://sts");
    }
}
