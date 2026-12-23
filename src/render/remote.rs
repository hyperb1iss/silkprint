use url::Url;

use super::semantics::is_http_url;

/// A file from the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    /// Where it was in the end.
    pub url: Url,
    pub media_type: Option<String>,
    pub bytes: Vec<u8>,
}

impl RemoteFile {
    /// What to call the file, with an extension that says what's in it if
    /// either the address or the server knows.
    pub fn name(&self) -> Option<String> {
        let name = file_name(&self.url)?;
        let media_type = self.media_type.as_deref().unwrap_or_default();
        let is_markdown = media_type.starts_with("text/markdown");
        if is_markdown && !name.contains('.') {
            return Some(format!("{name}.md"));
        }
        Some(name)
    }
}

/// The last part of a URL's path.
pub fn file_name(url: &Url) -> Option<String> {
    let name = url.path_segments()?.next_back()?;
    let name = percent_decode(name);
    (!name.is_empty()).then_some(name)
}

pub(super) fn percent_decode(text: &str) -> String {
    // A form is decoded the same way, once its separators stand for themselves.
    let text = text
        .replace('+', "%2B")
        .replace('&', "%26")
        .replace('=', "%3D");
    url::form_urlencoded::parse(text.as_bytes())
        .next()
        .map(|(name, _)| name.into_owned())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteInput {
    Url(Url),
    GitHub(GitHubReference),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubReference {
    pub owner: String,
    pub repo: String,
    pub path: String,
    pub reference: String,
}

pub fn parse_remote_input(value: &str) -> Result<Option<RemoteInput>, String> {
    if let Some(spec) = value.strip_prefix("gh:") {
        return parse_github_reference(spec)
            .map(RemoteInput::GitHub)
            .map(Some);
    }

    if is_http_url(value) {
        let url = Url::parse(value).map_err(|err| format!("invalid URL: {err}"))?;
        return Ok(Some(RemoteInput::Url(url)));
    }

    Ok(None)
}

impl RemoteInput {
    pub fn url(&self) -> Result<Url, String> {
        match self {
            Self::Url(url) => Ok(url.clone()),
            Self::GitHub(reference) => reference.to_raw_url(),
        }
    }

    /// Where to look for the document, best first. A page on GitHub is mostly
    /// buttons around a file, so go for the file.
    pub fn candidates(&self) -> Result<Vec<Url>, String> {
        let url = self.url()?;
        let file = github_file(&url);
        Ok(file.into_iter().chain([url]).collect())
    }
}

/// The file shown by a page on github.com, or the README of a repository.
fn github_file(url: &Url) -> Option<Url> {
    if url.host_str() != Some("github.com") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let path = match segments.as_slice() {
        [owner, repo] => format!("{owner}/{repo}/HEAD/README.md"),
        [owner, repo, "tree", reference] => format!("{owner}/{repo}/{reference}/README.md"),
        [owner, repo, "blob", rest @ ..] if rest.len() >= 2 => {
            format!("{owner}/{repo}/{}", rest.join("/"))
        }
        _ => return None,
    };
    Url::parse(&format!("https://raw.githubusercontent.com/{path}")).ok()
}

impl GitHubReference {
    fn to_raw_url(&self) -> Result<Url, String> {
        let mut url = Url::parse("https://raw.githubusercontent.com/")
            .map_err(|err| format!("invalid GitHub raw base URL: {err}"))?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|()| "invalid GitHub raw base URL".to_string())?;
            segments.push(&self.owner).push(&self.repo);
            for segment in self.reference.split('/') {
                segments.push(segment);
            }
            for segment in self.path.split('/') {
                segments.push(segment);
            }
        }
        Ok(url)
    }
}

fn parse_github_reference(spec: &str) -> Result<GitHubReference, String> {
    let (owner, rest) = spec
        .split_once('/')
        .ok_or_else(|| "expected gh:owner/repo[/path][@ref]".to_string())?;
    validate_github_segment(owner, "owner")?;

    let repo_end = rest.find(['/', '@']).unwrap_or(rest.len());
    let repo = &rest[..repo_end];
    validate_github_segment(repo, "repo")?;

    let tail = &rest[repo_end..];
    let (path, reference) = if let Some(reference) = tail.strip_prefix('@') {
        ("README.md", reference)
    } else if let Some(path_ref) = tail.strip_prefix('/') {
        split_path_and_ref(path_ref)
    } else {
        ("README.md", "HEAD")
    };

    validate_github_path(path)?;
    validate_github_ref(reference)?;

    Ok(GitHubReference {
        owner: owner.to_string(),
        repo: repo.to_string(),
        path: path.to_string(),
        reference: reference.to_string(),
    })
}

fn split_path_and_ref(path_ref: &str) -> (&str, &str) {
    if let Some((path, reference)) = path_ref.rsplit_once('@') {
        (path, reference)
    } else {
        (path_ref, "HEAD")
    }
}

fn validate_github_segment(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty()
        || value.starts_with('.')
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(format!("invalid GitHub {label}"));
    }
    Ok(())
}

fn validate_github_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        return Err("invalid GitHub path".to_string());
    }
    Ok(())
}

fn validate_github_ref(reference: &str) -> Result<(), String> {
    if reference.is_empty()
        || reference.starts_with('/')
        || reference
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        return Err("invalid GitHub ref".to_string());
    }
    Ok(())
}

/// Fetch a document, following redirects.
#[cfg(all(not(target_arch = "wasm32"), feature = "terminal"))]
pub fn fetch_remote_document(input: &RemoteInput) -> Result<RemoteFile, String> {
    let request = Request {
        // Some sites have the Markdown their pages are made from.
        accept: "text/markdown, text/html;q=0.9, */*;q=0.8",
        limit: MAX_DOCUMENT_BYTES,
        seconds: 60,
    };
    let mut result = Err("nothing to fetch".to_string());
    for url in input.candidates()? {
        result = request.fetch(url);
        if result.is_ok() {
            break;
        }
    }
    result
}

/// Fetch a file that is part of a document, such as a picture.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn fetch_remote_bytes(url: &str) -> Result<Vec<u8>, String> {
    let url = Url::parse(url).map_err(|err| format!("invalid URL: {err}"))?;
    let request = Request {
        accept: "*/*",
        limit: MAX_REMOTE_BYTES,
        seconds: 20,
    };
    request.fetch(url).map(|file| file.bytes)
}

#[cfg(not(target_arch = "wasm32"))]
struct Request {
    accept: &'static str,
    limit: u64,
    /// How long each step may take.
    seconds: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl Request {
    fn fetch(&self, mut url: Url) -> Result<RemoteFile, String> {
        validate_fetch_url(&url)?;
        let agent = ureq::Agent::with_parts(
            hardened_fetch_config(std::time::Duration::from_secs(self.seconds)),
            ureq::unversioned::transport::DefaultConnector::default(),
            PublicResolver::default(),
        );
        for _ in 0..=MAX_REDIRECTS {
            let mut response = agent
                .get(url.as_str())
                .header("User-Agent", USER_AGENT)
                .header("Accept", self.accept)
                .call()
                .map_err(fetch_error_message)?;
            let header = |name: &str| {
                let value = response.headers().get(name)?.to_str().ok()?;
                Some(value.to_string())
            };
            if response.status().is_redirection() {
                let location = header("location").ok_or("it redirects to nowhere")?;
                url = redirected(&url, &location)?;
                continue;
            }
            let media_type = header("content-type");
            let bytes = response
                .body_mut()
                .with_config()
                .limit(self.limit)
                .read_to_vec()
                .map_err(|err| err.to_string())?;
            return Ok(RemoteFile {
                url,
                media_type,
                bytes,
            });
        }
        Err("too many redirects".to_string())
    }
}

/// Where a redirect leads, if it may. Every step has to pass the checks the
/// first address did, and encryption is not given up along the way.
#[cfg(not(target_arch = "wasm32"))]
fn redirected(from: &Url, location: &str) -> Result<Url, String> {
    let mut to = from
        .join(location)
        .map_err(|err| format!("it redirects to an invalid URL: {err}"))?;
    if from.scheme() == "https" && to.scheme() != "https" {
        return Err("it redirects to an address without encryption".to_string());
    }
    validate_fetch_url(&to)?;
    to.set_fragment(None);
    Ok(to)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn validate_remote_link(url: &str) -> Result<(), String> {
    use std::time::Duration;

    let parsed = Url::parse(url).map_err(|err| format!("invalid URL: {err}"))?;
    validate_fetch_url(&parsed)?;

    let config = hardened_fetch_config(Duration::from_secs(10));
    let agent = ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        PublicResolver::default(),
    );
    agent
        .head(parsed.as_str())
        .header("User-Agent", USER_AGENT)
        .call()
        .map(|_| ())
        .map_err(fetch_error_message)
}

#[cfg(not(target_arch = "wasm32"))]
fn hardened_fetch_config(timeout: std::time::Duration) -> ureq::config::Config {
    ureq::config::Config::builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        // Proxy CONNECT would let the proxy resolve the original host again.
        .proxy(None)
        .build()
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_error_message(err: ureq::Error) -> String {
    match err {
        ureq::Error::HostNotFound => "blocked non-public or unresolvable host".to_string(),
        other => other.to_string(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn validate_fetch_url(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https URLs are supported".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URLs with credentials are not supported".to_string());
    }
    let Some(host) = url.host() else {
        return Err("URL is missing a host".to_string());
    };
    if !host_is_public(&host) {
        return Err("blocked non-public or unresolvable host".to_string());
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
struct PublicResolver {
    inner: ureq::unversioned::resolver::DefaultResolver,
}

#[cfg(not(target_arch = "wasm32"))]
impl ureq::unversioned::resolver::Resolver for PublicResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        if all_addrs_are_global(addrs.iter()) {
            Ok(addrs)
        } else {
            Err(ureq::Error::HostNotFound)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn all_addrs_are_global<'a>(addrs: impl IntoIterator<Item = &'a std::net::SocketAddr>) -> bool {
    addrs.into_iter().all(|addr| is_global_ip(addr.ip()))
}

#[cfg(not(target_arch = "wasm32"))]
fn host_is_public(host: &url::Host<&str>) -> bool {
    use url::Host;

    match host {
        Host::Domain(domain) => {
            let lower = domain.to_ascii_lowercase();
            let lower = lower.trim_end_matches('.');
            let last_label = lower.rsplit('.').next().unwrap_or(lower);
            !lower.is_empty() && last_label != "localhost" && last_label != "local"
        }
        Host::Ipv4(ip) => is_global_ip((*ip).into()),
        Host::Ipv6(ip) => is_global_ip((*ip).into()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn is_global_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_global_ip(IpAddr::V4(v4));
            }
            let segments = v6.segments();
            if let Some(v4) = embedded_ipv4(segments) {
                return is_global_ip(IpAddr::V4(v4));
            }
            let first = segments[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn embedded_ipv4(segments: [u16; 8]) -> Option<std::net::Ipv4Addr> {
    let tail = || {
        let [a, b] = segments[6].to_be_bytes();
        let [c, d] = segments[7].to_be_bytes();
        std::net::Ipv4Addr::new(a, b, c, d)
    };

    if segments[..6] == [0, 0, 0, 0, 0, 0]
        || segments[..6] == [0, 0, 0, 0, 0xffff, 0]
        || segments[..6] == [0x0064, 0xff9b, 0, 0, 0, 0]
    {
        return Some(tail());
    }

    if segments[0] == 0x2002 {
        let [a, b] = segments[1].to_be_bytes();
        let [c, d] = segments[2].to_be_bytes();
        return Some(std::net::Ipv4Addr::new(a, b, c, d));
    }

    None
}

#[cfg(not(target_arch = "wasm32"))]
const USER_AGENT: &str = concat!("silkprint/", env!("CARGO_PKG_VERSION"));

#[cfg(not(target_arch = "wasm32"))]
const MAX_REDIRECTS: usize = 5;

#[cfg(not(target_arch = "wasm32"))]
const MAX_REMOTE_BYTES: u64 = 20 * 1024 * 1024;

#[cfg(all(not(target_arch = "wasm32"), feature = "terminal"))]
const MAX_DOCUMENT_BYTES: u64 = 128 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_reference_defaults() {
        let input = parse_remote_input("gh:hyperb1iss/silkprint")
            .expect("parse")
            .expect("remote");
        let RemoteInput::GitHub(reference) = input else {
            panic!("expected gh reference");
        };

        assert_eq!(reference.owner, "hyperb1iss");
        assert_eq!(reference.repo, "silkprint");
        assert_eq!(reference.path, "README.md");
        assert_eq!(reference.reference, "HEAD");
        assert_eq!(
            reference.to_raw_url().expect("raw").as_str(),
            "https://raw.githubusercontent.com/hyperb1iss/silkprint/HEAD/README.md"
        );
    }

    #[test]
    fn parses_uppercase_http_urls() {
        let input = parse_remote_input("HTTPS://example.com/README.md")
            .expect("parse")
            .expect("remote");

        assert!(
            matches!(input, RemoteInput::Url(url) if url.as_str() == "https://example.com/README.md")
        );
    }

    #[test]
    fn parses_github_reference_with_path_and_ref() {
        let input = parse_remote_input("gh:owner/repo/docs/guide.md@feature/remote-docs")
            .expect("parse")
            .expect("remote");
        let RemoteInput::GitHub(reference) = input else {
            panic!("expected gh reference");
        };

        assert_eq!(reference.path, "docs/guide.md");
        assert_eq!(reference.reference, "feature/remote-docs");
        assert_eq!(
            reference.to_raw_url().expect("raw").as_str(),
            "https://raw.githubusercontent.com/owner/repo/feature/remote-docs/docs/guide.md"
        );
    }

    #[test]
    fn parses_github_reference_with_repo_ref_only() {
        let input = parse_remote_input("gh:owner/repo@release/2026")
            .expect("parse")
            .expect("remote");
        let RemoteInput::GitHub(reference) = input else {
            panic!("expected gh reference");
        };

        assert_eq!(reference.path, "README.md");
        assert_eq!(reference.reference, "release/2026");
    }

    #[test]
    fn rejects_bad_github_references() {
        for value in [
            "gh:owner",
            "gh:/repo",
            "gh:owner/repo/../secret.md",
            "gh:owner/repo/docs/@main",
            "gh:owner/repo@../main",
        ] {
            assert!(parse_remote_input(value).is_err(), "{value}");
        }
    }

    #[test]
    fn github_pages_lead_to_the_files_they_show() {
        let first = |url: &str| {
            let input = RemoteInput::Url(Url::parse(url).expect("url"));
            let candidates = input.candidates().expect("candidates");
            assert_eq!(candidates.last().map(Url::as_str), Some(url));
            candidates[0].to_string()
        };
        let raw = "https://raw.githubusercontent.com/o/r";
        assert_eq!(
            first("https://github.com/o/r"),
            format!("{raw}/HEAD/README.md")
        );
        assert_eq!(
            first("https://github.com/o/r/blob/main/docs/a%20b.md"),
            format!("{raw}/main/docs/a%20b.md")
        );
        for page in [
            "https://github.com/o/r/issues/5",
            "https://github.com/o",
            "https://example.com/o/r",
        ] {
            assert_eq!(first(page), page);
        }
    }

    #[test]
    fn remote_files_are_named_after_their_address() {
        let name = |url: &str, media_type: Option<&str>| {
            let file = RemoteFile {
                url: Url::parse(url).expect("url"),
                media_type: media_type.map(str::to_string),
                bytes: Vec::new(),
            };
            file.name()
        };
        assert_eq!(name("https://a.b/", None), None);
        assert_eq!(
            name("https://a.b/x/my%20notes+1&2=3.md?raw", None).as_deref(),
            Some("my notes+1&2=3.md")
        );
        let markdown = Some("text/markdown; charset=utf-8");
        assert_eq!(name("https://a.b/x", markdown).as_deref(), Some("x.md"));
        assert_eq!(
            name("https://a.b/x.txt", markdown).as_deref(),
            Some("x.txt")
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn redirects_are_held_to_the_same_rules() {
        let from = Url::parse("https://example.com/docs/a").expect("url");
        let to = |location: &str| redirected(&from, location).map(|url| url.to_string());

        assert_eq!(to("b#part"), Ok("https://example.com/docs/b".to_string()));
        assert_eq!(
            to("https://www.example.com/"),
            Ok("https://www.example.com/".to_string())
        );
        for refused in [
            "http://example.com/",
            "https://127.0.0.1/",
            "https://localhost/",
            "https://me:pw@example.com/",
            "file:///etc/passwd",
        ] {
            assert!(to(refused).is_err(), "{refused}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ssrf_guard_blocks_local_and_private_hosts() {
        for value in [
            "http://localhost/x.png",
            "http://127.0.0.1/x.png",
            "http://169.254.169.254/latest/meta-data",
            "http://10.0.0.5/x",
            "http://192.168.1.1/x",
            "http://[::1]/x",
            "http://[::ffff:127.0.0.1]/x",
            "http://[::ffff:169.254.169.254]/x",
            "http://[::ffff:0:127.0.0.1]/x",
            "http://[::192.168.1.1]/x",
            "http://[64:ff9b::127.0.0.1]/x",
            "http://[2002:0a00:0001::]/x",
            "https://printer.local/x",
            "https://printer.local./x",
            "ftp://example.com/x",
        ] {
            let url = Url::parse(value).expect("url");
            assert!(validate_fetch_url(&url).is_err(), "{value}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ssrf_resolver_rejects_dns_rebinding_address_sets() {
        let public: std::net::SocketAddr = "93.184.216.34:443".parse().expect("public");
        let private: std::net::SocketAddr = "127.0.0.1:443".parse().expect("private");

        assert!(all_addrs_are_global([public].iter()));
        assert!(!all_addrs_are_global([public, private].iter()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn hardened_fetch_config_ignores_env_proxies() {
        let config = hardened_fetch_config(std::time::Duration::from_secs(20));

        assert!(config.proxy().is_none());
        assert_eq!(config.max_redirects(), 0);
    }
}
