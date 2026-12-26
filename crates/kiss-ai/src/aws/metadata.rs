//! The credential endpoints that Amazon runs beside a container and an instance.

use super::credentials::{CredentialError, KeyReply, Result, Search};
use super::{DispatchError, Keys, back_off};
use kiss_net::{Client, HeaderMap, HeaderValue, Method, RequestBuilder, StatusCode, Url};
use std::time::Duration;

/// How long an endpoint has. These are on the same computer or do not exist.
struct Limits {
    connect: Duration,
    read: Duration,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Limits {
    fn client(&self) -> Client {
        kiss_net::client()
            .connect_timeout(self.connect)
            .redirect(kiss_net::redirect::Policy::none())
            .build()
            .expect("the settings of the client are valid")
    }

    async fn send(&self, request: RequestBuilder) -> std::result::Result<Reply, DispatchError> {
        let reply = async {
            let response = request.timeout(self.read).send().await?;
            Ok(Reply {
                status: response.status(),
                headers: response.headers().clone(),
                body: response.text().await?,
            })
        };
        reply.await.map_err(|error: kiss_net::Error| {
            if error.is_timeout() && !error.is_connect() {
                return DispatchError::read_timeout(self.read);
            }
            DispatchError::new(&error, self.connect)
        })
    }
}

impl Search<'_> {
    /// Asks the endpoint of Amazon ECS and EKS.
    pub(super) async fn keys_from_container(&self) -> Result<Keys> {
        const LIMITS: Limits = Limits {
            connect: Duration::from_secs(2),
            read: Duration::from_secs(5),
        };
        const ATTEMPTS: u32 = 3;
        let token = match self.env.var("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE") {
            Some(file) => Some(
                std::fs::read(file)
                    .map_err(|error| CredentialError::Provider(error.to_string()))?,
            ),
            None => self
                .env
                .var("AWS_CONTAINER_AUTHORIZATION_TOKEN")
                .map(|token| token.as_bytes().to_vec()),
        };
        let token = token
            .map(|token| HeaderValue::from_bytes(&token))
            .transpose()
            .map_err(|error| {
                CredentialError::Invalid(format!(
                    "the auth token could not be used as an HTTP header value. {error}"
                ))
            })?;
        let url = self.container_url()?;
        let client = LIMITS.client();
        let mut attempt = 1;
        loop {
            let mut request = client
                .get(url.as_str())
                .header("accept", "application/json");
            if let Some(token) = &token {
                request = request.header("authorization", token.clone());
            }
            let (error, passing) = match LIMITS.send(request).await {
                Ok(reply) => match container_keys(&reply) {
                    Ok(keys) => return Ok(keys),
                    // A reply that is no credential can be a passing failure too.
                    Err(error @ CredentialError::Unhandled(_)) => (error, true),
                    Err(error) => (error, reply.status.is_server_error()),
                },
                Err(error) => (CredentialError::Unhandled(error.as_cause()), true),
            };
            if !passing || attempt == ATTEMPTS {
                return Err(error);
            }
            back_off(attempt).await;
            attempt += 1;
        }
    }

    fn container_url(&self) -> Result<String> {
        if let Some(path) = self.env.var("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI") {
            return Ok(format!("http://169.254.170.2{path}"));
        }
        let Some(full) = self.env.var("AWS_CONTAINER_CREDENTIALS_FULL_URI") else {
            return Err(CredentialError::NotLoaded(
                "ECS provider not configured".into(),
            ));
        };
        let refused = |why: &str| {
            CredentialError::Invalid(format!("invalid full URI for ECS provider ({why}): {full}"))
        };
        let url = Url::parse(full).map_err(|_| refused("URI was invalid"))?;
        // Only HTTPS may leave this computer.
        let is_near = match url.host() {
            Some(url::Host::Domain(name)) => name == "localhost",
            Some(url::Host::Ipv4(address)) => {
                address.is_loopback() || matches!(address.octets(), [169, 254, 170, 2 | 23])
            }
            Some(url::Host::Ipv6(address)) => {
                address.is_loopback() || address.segments() == [0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x23]
            }
            None => false,
        };
        if url.scheme() != "https" && !is_near {
            return Err(refused("URI did not refer to an allowed IP address"));
        }
        Ok(full.to_owned())
    }

    /// Asks for the role of an EC2 instance, with version 2 of its metadata service.
    pub(super) async fn keys_from_instance(&self) -> Result<Keys> {
        let is_off = self.env.var("AWS_EC2_METADATA_DISABLED");
        if is_off.is_some_and(|value| value.eq_ignore_ascii_case("true")) {
            return Err(CredentialError::NotLoaded(
                "IMDS disabled by AWS_EC2_METADATA_DISABLED env var set to `true`".into(),
            ));
        }
        let service = Instance {
            client: INSTANCE.client(),
            base: self.instance_url(),
        };
        let token = service.token().await?;
        let folder = "latest/meta-data/iam/security-credentials/";
        let role = service.get(folder, &token).await?;
        if role.status == StatusCode::NOT_FOUND {
            return Err(CredentialError::NotLoaded("received 404 from IMDS".into()));
        }
        let role = role.accepted()?;
        let reply = service.get(&format!("{folder}{role}"), &token).await?;
        let reply = KeyReply::parse(&reply.accepted()?).map_err(CredentialError::Unhandled)?;
        match reply.error() {
            Some((code @ "AssumeRoleUnauthorizedAccess", message)) => {
                Err(CredentialError::Invalid(format!(
                    "Incorrect IMDS/IAM configuration: [{code}] {message}. Hint: Does this role have a trust relationship with EC2?"
                )))
            }
            Some((code, message)) => Err(CredentialError::Provider(format!(
                "Error retrieving credentials from IMDS: {code} {message}"
            ))),
            None => reply.keys(true).map_err(CredentialError::Unhandled),
        }
    }

    fn instance_url(&self) -> String {
        let settings = self
            .files
            .as_ref()
            .ok()
            .and_then(|files| files.profiles.get(self.profile.unwrap_or("default")));
        let setting = |variable: &str, name: &str| {
            let in_profile = || settings?.get(name).map(String::as_str);
            self.env.var(variable).or_else(in_profile)
        };
        let own = setting(
            "AWS_EC2_METADATA_SERVICE_ENDPOINT",
            "ec2_metadata_service_endpoint",
        );
        let mode = setting(
            "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE",
            "ec2_metadata_service_endpoint_mode",
        );
        let standard = match mode {
            Some(mode) if mode.eq_ignore_ascii_case("ipv6") => "http://[fd00:ec2::254]",
            _ => "http://169.254.169.254",
        };
        own.unwrap_or(standard).trim_end_matches('/').to_owned()
    }
}

fn container_keys(reply: &Reply) -> Result<Keys> {
    if !reply.status.is_success() {
        return Err(CredentialError::Provider(format!(
            "Non-success status from HTTP credential provider: StatusCode({})",
            reply.status.as_u16()
        )));
    }
    let reply = KeyReply::parse(&reply.body).map_err(CredentialError::Unhandled)?;
    match reply.error() {
        Some((code, message)) => Err(CredentialError::Provider(format!(
            "failed to load credentials [{code}]: {message}"
        ))),
        None => reply.keys(true).map_err(CredentialError::Unhandled),
    }
}

const INSTANCE: Limits = Limits {
    connect: Duration::from_secs(1),
    read: Duration::from_secs(1),
};

struct Instance {
    client: Client,
    base: String,
}

impl Instance {
    /// Sends a request again only after an error of the server. Most computers have no metadata
    /// service, and there it must not take long.
    async fn send(
        &self,
        method: Method,
        path: &str,
        header: (&'static str, &str),
    ) -> std::result::Result<Reply, DispatchError> {
        const ATTEMPTS: u32 = 4;
        let url = format!("{}/{path}", self.base);
        let mut attempt = 1;
        loop {
            let mut request = self
                .client
                .request(method.clone(), url.as_str())
                .header(header.0, header.1);
            if method == Method::PUT {
                request = request.body("");
            }
            let reply = INSTANCE.send(request).await?;
            let passing =
                reply.status.is_server_error() || reply.status == StatusCode::UNAUTHORIZED;
            if !passing || attempt == ATTEMPTS {
                return Ok(reply);
            }
            back_off(attempt).await;
            attempt += 1;
        }
    }

    /// The token that every other request needs.
    async fn token(&self) -> Result<String> {
        const LIFETIME: &str = "x-aws-ec2-metadata-token-ttl-seconds";
        let reply = self
            .send(Method::PUT, "latest/api/token", (LIFETIME, "21600"))
            .await
            .map_err(|error| {
                CredentialError::NotLoaded(format!(
                    "could not communicate with IMDS: dispatch failure: {error}"
                ))
            })?;
        let lifetime = reply.headers.get(LIFETIME).map(HeaderValue::to_str);
        let why = match (reply.status.as_u16(), lifetime) {
            (400, _) => "invalid request parameters. This indicates an SDK bug.",
            (403, _) => {
                "request forbidden: IMDS is disabled or the caller has insufficient permissions."
            }
            (_, None) => "token response did not contain a TTL header",
            (_, Some(Ok(seconds))) if seconds.parse::<u64>().is_ok() => return Ok(reply.body),
            _ => "the returned TTL was invalid",
        };
        Err(CredentialError::Provider(format!(
            "failed to load IMDS session token: service error: {why}"
        )))
    }

    async fn get(&self, path: &str, token: &str) -> Result<Reply> {
        self.send(Method::GET, path, ("x-aws-ec2-metadata-token", token))
            .await
            .map_err(|error| {
                CredentialError::Provider(format!(
                    "an unexpected error occurred communicating with IMDS: {}",
                    error.cause
                ))
            })
    }
}

impl Reply {
    /// The body, when the status is a success.
    fn accepted(self) -> Result<String> {
        if self.status.is_success() {
            return Ok(self.body);
        }
        Err(CredentialError::Provider(format!(
            "error response from IMDS (code: {})",
            self.status.as_u16()
        )))
    }
}
