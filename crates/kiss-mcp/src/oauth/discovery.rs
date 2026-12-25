//! Finds the authorization server of a tool server: from the challenge in a 401, from the documents
//! under `/.well-known/`, or at last from fixed paths. Every document must fit the server that it
//! came from, and must not name an address inside the user's network.

use super::addresses::may_name;
use super::exchange::{self, MAX_REDIRECTS, Reply};
use anyhow::{Context as _, Result, anyhow, bail};
use kiss_net::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use serde_json::{Map, Value};
use url::Url;

const SERVER_DOCUMENT: &str = "/.well-known/oauth-authorization-server";
const OPENID_DOCUMENT: &str = "/.well-known/openid-configuration";
const RESOURCE_DOCUMENT: &str = "/.well-known/oauth-protected-resource";

/// What an authorization server says about itself (RFC 8414 or OpenID Connect).
#[derive(Debug, Clone, Deserialize)]
pub(super) struct Metadata {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub issuer: Option<String>,
    pub scopes_supported: Option<Vec<String>>,
    pub response_types_supported: Option<Vec<String>>,
    pub code_challenge_methods_supported: Option<Vec<String>>,
    #[serde(flatten)]
    more: Map<String, Value>,
}

impl Metadata {
    /// Whether the document has this member and it is `true`.
    pub fn claims(&self, name: &str) -> bool {
        self.more.get(name) == Some(&Value::Bool(true))
    }

    pub fn check_endpoints(&self) -> Result<()> {
        if let Err(error) = Url::parse(&self.authorization_endpoint) {
            bail!("OAuth error: Invalid authorization URL: {error}")
        }
        if let Err(error) = Url::parse(&self.token_endpoint) {
            bail!("OAuth error: Invalid token URL: {error}")
        }
        Ok(())
    }

    /// Whether the server knows the browser login with a code and PKCE.
    pub fn check_code_flow(&self) -> Result<()> {
        let knows = |list: &Option<Vec<String>>, name: &str| {
            list.as_ref()
                .is_none_or(|list| list.iter().any(|known| known == name))
        };
        if !knows(&self.response_types_supported, "code") {
            bail!("Invalid scope: code")
        }
        if !knows(&self.code_challenge_methods_supported, "S256") {
            bail!(
                "Authorization server does not support the required PKCE code challenge method (S256)"
            )
        }
        Ok(())
    }

    /// How a client may show its secret, when the server says so.
    pub fn auth_methods(&self) -> Option<Vec<&str>> {
        let methods = self.more.get("token_endpoint_auth_methods_supported")?;
        Some(
            methods
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect(),
        )
    }
}

/// What a tool server says about its sign-in (RFC 9728).
#[derive(Deserialize)]
struct ResourceDocument {
    resource: Option<String>,
    authorization_server: Option<String>,
    authorization_servers: Option<Vec<String>>,
    scopes_supported: Option<Vec<String>>,
}

pub(super) struct Discovery<'a> {
    base: &'a Url,
    /// Accept metadata without an issuer.
    allows_missing_issuer: bool,
    /// The resource that the document of the server names.
    pub resource: Option<String>,
    /// The scopes of the last challenge, and those of the document.
    challenge_scopes: Vec<String>,
    resource_scopes: Vec<String>,
}

impl<'a> Discovery<'a> {
    pub fn new(base: &'a Url, allows_missing_issuer: bool) -> Self {
        Self {
            base,
            allows_missing_issuer,
            resource: None,
            challenge_scopes: Vec::new(),
            resource_scopes: Vec::new(),
        }
    }

    /// Finds the metadata of the authorization server. `challenge` is the header of a 401, when the
    /// caller has one.
    pub async fn run(&mut self, challenge: Option<&str>) -> Result<Metadata> {
        if let Some(header) = challenge {
            let challenge = Challenge::read(header, self.base);
            self.note_scopes(challenge.scope);
            if let Some(url) = challenge.document
                && let Some(document) = self.resource_document(&url, true).await?
                && let Some(metadata) = self.authorization_server(&url, document).await?
            {
                return Ok(metadata);
            }
        }
        if let Some((url, document)) = self.find_resource_document().await?
            && let Some(metadata) = self.authorization_server(&url, document).await?
        {
            return Ok(metadata);
        }
        if let Some(metadata) = self.server_metadata(self.base, None).await? {
            return Ok(metadata);
        }
        // Servers of the first versions of the protocol have no documents, but these paths.
        Ok(Metadata {
            authorization_endpoint: at_path(self.base, "/authorize").into(),
            token_endpoint: at_path(self.base, "/token").into(),
            registration_endpoint: Some(at_path(self.base, "/register").into()),
            issuer: None,
            scopes_supported: None,
            response_types_supported: None,
            code_challenge_methods_supported: None,
            more: Map::new(),
        })
    }

    /// The scopes that the server asked for, each once.
    pub fn scopes(&self) -> Vec<String> {
        let mut scopes = Vec::new();
        for scope in self.challenge_scopes.iter().chain(&self.resource_scopes) {
            if !scopes.contains(scope) {
                scopes.push(scope.clone());
            }
        }
        scopes
    }

    fn note_scopes(&mut self, scope: Option<String>) {
        if let Some(scope) = scope.filter(|scope| !scope.trim().is_empty()) {
            self.challenge_scopes = scope.split_whitespace().map(str::to_string).collect();
        }
    }

    async fn find_resource_document(&mut self) -> Result<Option<(Url, ResourceDocument)>> {
        let mut asked = Vec::new();
        let probe = self.get(self.base).await?;
        if probe.status == StatusCode::UNAUTHORIZED
            && let Some(url) = self.challenged_document(&probe)
        {
            if let Some(document) = self.resource_document(&url, true).await? {
                return Ok(Some((url, document)));
            }
            asked.push(url);
        }
        let path = self.base.path().trim_matches('/');
        let paths = if path.is_empty() {
            vec![RESOURCE_DOCUMENT.to_string()]
        } else {
            vec![
                format!("{RESOURCE_DOCUMENT}/{path}"),
                format!("/{path}{RESOURCE_DOCUMENT}"),
                RESOURCE_DOCUMENT.to_string(),
            ]
        };
        for path in paths {
            let url = at_path(self.base, &path);
            if asked.contains(&url) {
                continue;
            }
            let reply = self.get(&url).await?;
            asked.push(url.clone());
            if reply.status == StatusCode::OK {
                if let Some(document) = self.read_resource_document(&url, &reply.body, false)? {
                    return Ok(Some((url, document)));
                }
            } else if reply.status == StatusCode::UNAUTHORIZED
                && let Some(url) = self.challenged_document(&reply)
                && !asked.contains(&url)
            {
                if let Some(document) = self.resource_document(&url, false).await? {
                    return Ok(Some((url, document)));
                }
                asked.push(url);
            }
        }
        Ok(None)
    }

    /// The document that a 401 points to.
    fn challenged_document(&mut self, reply: &Reply) -> Option<Url> {
        let challenge = reply
            .headers
            .get_all(header::WWW_AUTHENTICATE)
            .iter()
            .filter_map(|header| Some(Challenge::read(header.to_str().ok()?, self.base)))
            .find(|challenge| challenge.document.is_some())?;
        self.note_scopes(challenge.scope);
        challenge.document
    }

    async fn resource_document(
        &self,
        url: &Url,
        is_advertised: bool,
    ) -> Result<Option<ResourceDocument>> {
        let reply = self.get(url).await?;
        if reply.status != StatusCode::OK {
            return Ok(None);
        }
        self.read_resource_document(url, &reply.body, is_advertised)
    }

    /// Reads a document and checks that it is about this server. A wrong one is an error only when
    /// the server itself pointed to it.
    fn read_resource_document(
        &self,
        url: &Url,
        body: &[u8],
        is_advertised: bool,
    ) -> Result<Option<ResourceDocument>> {
        let Ok(document) = serde_json::from_slice::<ResourceDocument>(body) else {
            return Ok(None);
        };
        match document.check(self.base) {
            Ok(()) => Ok(Some(document)),
            Err(why) if is_advertised => {
                bail!("Protected resource metadata at {url} is unusable: {why}")
            }
            Err(_) => Ok(None),
        }
    }

    /// Asks the authorization servers that the document at `url` names, in order.
    async fn authorization_server(
        &mut self,
        url: &Url,
        document: ResourceDocument,
    ) -> Result<Option<Metadata>> {
        self.resource = document.resource;
        self.resource_scopes = document
            .scopes_supported
            .filter(|scopes| !scopes.is_empty())
            .unwrap_or_else(|| std::mem::take(&mut self.resource_scopes));
        let mut names: Vec<&str> = Vec::new();
        for name in document
            .authorization_server
            .iter()
            .chain(document.authorization_servers.iter().flatten())
        {
            let name = name.trim();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        for name in &names {
            let Ok(server) = url.join(name) else { continue };
            let is_own = server.scheme() == "https" && server.origin() == self.base.origin();
            if !may_name(self.base, &server, is_own) {
                continue;
            }
            let metadata = if server.path().contains("/.well-known/") {
                self.server_document(&server, None).await?
            } else {
                self.server_metadata(&server, Some(server.as_str())).await?
            };
            if metadata.is_some() {
                return Ok(metadata);
            }
        }
        if names.is_empty() {
            return Ok(None);
        }
        bail!(
            "Protected resource metadata at {url} names authorization servers {}, but none published usable metadata",
            names.join(", ")
        )
    }

    /// Looks for the metadata of the authorization server at `server` in the known places.
    async fn server_metadata(
        &self,
        server: &Url,
        issuer: Option<&str>,
    ) -> Result<Option<Metadata>> {
        let path = server.path().trim_matches('/');
        let paths = if path.is_empty() {
            vec![SERVER_DOCUMENT.to_string(), OPENID_DOCUMENT.to_string()]
        } else {
            vec![
                format!("{SERVER_DOCUMENT}/{path}"),
                format!("{OPENID_DOCUMENT}/{path}"),
                format!("/{path}{OPENID_DOCUMENT}"),
                SERVER_DOCUMENT.to_string(),
            ]
        };
        for path in paths {
            let metadata = self
                .server_document(&at_path(server, &path), issuer)
                .await?;
            if metadata.is_some() {
                return Ok(metadata);
            }
        }
        Ok(None)
    }

    async fn server_document(&self, url: &Url, issuer: Option<&str>) -> Result<Option<Metadata>> {
        let reply = self.get(url).await?;
        if reply.status != StatusCode::OK {
            return Ok(None);
        }
        let Ok(metadata) = serde_json::from_slice::<Metadata>(&reply.body) else {
            return Ok(None);
        };
        let Some(expected) = issuer
            .map(str::to_string)
            .or_else(|| issuer_of_document(url))
        else {
            return Ok(Some(metadata));
        };
        match &metadata.issuer {
            Some(received) if !is_same_issuer(received, &expected) => bail!(
                "Authorization server issuer mismatch: expected {expected}, received {received}"
            ),
            None if !self.allows_missing_issuer => {
                bail!("Authorization server response missing required issuer: expected {expected}")
            }
            _ => Ok(Some(metadata)),
        }
    }

    /// A GET that follows redirects of the same origin only.
    async fn get(&self, url: &Url) -> Result<Reply> {
        self.get_near(url)
            .await
            .with_context(|| format!("OAuth metadata discovery failed for {url}"))
    }

    async fn get_near(&self, url: &Url) -> Result<Reply> {
        let headers = HeaderMap::from_iter([(
            kiss_net::HeaderName::from_static("mcp-protocol-version"),
            HeaderValue::from_static("2024-11-05"),
        )]);
        let mut at = url.clone();
        for _ in 0..MAX_REDIRECTS {
            let reply = exchange::send(self.base, Method::GET, &at, headers.clone(), None).await?;
            let status = reply.status;
            if status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429) {
                bail!("unexpected HTTP status {status}")
            }
            let next = match reply.location(&at) {
                Some(next) if status.is_redirection() => next?,
                _ => return Ok(reply),
            };
            if next.origin() != at.origin() {
                bail!("OAuth discovery redirect to non-same-origin URL rejected: {next}")
            }
            at = next;
        }
        Err(anyhow!("OAuth request exceeded {MAX_REDIRECTS} redirects"))
    }
}

/// `url` with another path, and without a query and a fragment.
fn at_path(url: &Url, path: &str) -> Url {
    let mut url = url.clone();
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    url
}

impl ResourceDocument {
    /// Whether the document is about the server at `base`.
    fn check(&self, base: &Url) -> Result<()> {
        let Some(resource) = &self.resource else {
            if self.authorization_server.is_none() && self.authorization_servers.is_none() {
                bail!(
                    "the document carries neither `resource` nor an authorization server reference"
                )
            }
            bail!("Protected resource metadata missing required resource field")
        };
        let Ok(url) = Url::parse(resource) else {
            bail!("Protected resource metadata resource field is not a valid URL: {resource}")
        };
        if url.fragment().is_some() {
            bail!(
                "Protected resource metadata resource does not permit fragment in URL as specified by RFC 8707"
            )
        }
        let is_above = base.path().strip_prefix(url.path()).is_some_and(|rest| {
            rest.is_empty() || rest.starts_with('/') || url.path().ends_with('/')
        });
        if *base != url && !(base.origin() == url.origin() && is_above) {
            bail!(
                "Protected resource metadata resource mismatch: reference '{base}', permitted '{url}'"
            )
        }
        Ok(())
    }
}

/// The issuer that a document at this address must name (RFC 8414), when the address has a known
/// form.
fn issuer_of_document(url: &Url) -> Option<String> {
    let path = url.path();
    let issuer = [SERVER_DOCUMENT, OPENID_DOCUMENT]
        .iter()
        .find_map(|document| {
            path.strip_prefix(document)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .or_else(|| path.strip_suffix(OPENID_DOCUMENT))?;
    Some(at_path(url, issuer).into())
}

/// Issuers are compared as text, but the slash after a bare host does not count.
fn is_same_issuer(one: &str, other: &str) -> bool {
    let bare = |issuer: &str| {
        let short = issuer.strip_suffix('/').unwrap_or(issuer);
        let is_host = Url::parse(short).is_ok_and(|url| url.path().trim_matches('/').is_empty());
        if is_host { short } else { issuer }.to_string()
    };
    bare(one) == bare(other)
}

/// What a `WWW-Authenticate` header says about the sign-in.
struct Challenge {
    document: Option<Url>,
    scope: Option<String>,
}

impl Challenge {
    fn read(header: &str, base: &Url) -> Self {
        const DOCUMENT: &str = "resource_metadata=";
        const SCOPE: &str = "scope=";
        // The names have no case, and ASCII keeps every position in place.
        let names = header.to_ascii_lowercase();
        let mut from = 0;
        let mut document = None;
        while document.is_none()
            && let Some(at) = names[from..].find(DOCUMENT)
        {
            from += at + DOCUMENT.len();
            document = parameter(&header[from..]).and_then(|value| document_url(&value, base));
        }
        let scope = names
            .find(SCOPE)
            .and_then(|at| parameter(&header[at + SCOPE.len()..]));
        Self { document, scope }
    }
}

/// The value at the start of `text`: a quoted text, or all up to the next separator.
fn parameter(text: &str) -> Option<String> {
    let text = text.trim_start_matches([' ', '\t']);
    let Some(quoted) = text.strip_prefix('"') else {
        return text.split([',', ';', ' ', '\t']).next().map(str::to_string);
    };
    let mut value = String::new();
    let mut characters = quoted.chars();
    loop {
        match characters.next()? {
            '"' => return Some(value),
            '\\' => value.push(characters.next()?),
            character => value.push(character),
        }
    }
}

/// The document that a challenge names, when the server at `base` may name it.
fn document_url(value: &str, base: &Url) -> Option<Url> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let url = base.join(value).ok()?;
    let is_own = matches!(url.scheme(), "http" | "https") && url.origin() == base.origin();
    let is_downgrade = base.scheme() == "https" && url.scheme() != "https";
    (is_own || !is_downgrade && may_name(base, &url, false)).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn a_challenge_names_a_document_and_scopes() {
        let base = url("https://mcp.example.com/mcp");
        let read = |header: &str| {
            let challenge = Challenge::read(header, &base);
            (challenge.document.map(String::from), challenge.scope)
        };
        assert_eq!(
            read(r#"Bearer Resource_Metadata="https://a.example/x", scope="a \"b\"""#),
            (
                Some("https://a.example/x".to_string()),
                Some(r#"a "b""#.to_string())
            )
        );
        assert_eq!(
            read("Bearer resource_metadata=http://10.0.0.1/x, resource_metadata=/doc"),
            (Some("https://mcp.example.com/doc".to_string()), None)
        );
        assert_eq!(read("Bearer resource_metadata=\"/doc"), (None, None));
    }

    #[test]
    fn a_document_must_be_about_its_server() {
        let base = url("https://h/a/b");
        let check = |resource: &str| {
            let document = ResourceDocument {
                resource: Some(resource.to_string()),
                authorization_server: None,
                authorization_servers: None,
                scopes_supported: None,
            };
            document.check(&base).is_ok()
        };
        assert!(check("https://h/a/b"));
        assert!(check("https://h:443/a"));
        assert!(check("https://h"));
        assert!(!check("https://h/a/bc"));
        assert!(!check("https://h/a/b#c"));
        assert!(!check("https://other/a/b"));
    }

    #[test]
    fn a_document_names_the_issuer_of_its_address() {
        let issuer = |text: &str| issuer_of_document(&url(text));
        assert_eq!(
            issuer("https://h/.well-known/oauth-authorization-server/x").as_deref(),
            Some("https://h/x")
        );
        assert_eq!(
            issuer("https://h/x/.well-known/openid-configuration").as_deref(),
            Some("https://h/x")
        );
        assert_eq!(issuer("https://h/other"), None);
        assert!(is_same_issuer("https://h", "https://h/"));
        assert!(!is_same_issuer("https://h/x", "https://h/x/"));
    }
}
