use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use reqwest::redirect::Policy;
use reqwest::tls::Version;
use reqwest::{Client, NoProxy, Proxy};
use rustman_core::domain::proxy::{ProxyEndpoint, ResolvedProxy};

const USER_AGENT: &str = concat!("rustman/", env!("CARGO_PKG_VERSION"));

/// Hosts never sent through a proxy, whatever the environment says: a
/// proxy can't reach the user's own machine, and browsers bypass it too.
const LOOPBACK: &str = "localhost,127.0.0.0/8,::1";

/// Connection-level TLS behaviour, for endpoints a browser or curl reaches but
/// a default rustls client does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TlsOptions {
    /// Accept self-signed, untrusted or mismatched certificates, like `curl -k`.
    pub accept_invalid_certs: bool,
    /// Offer only HTTP/1.1 in ALPN. Some servers and middleboxes reset the
    /// connection when offered `h2`, and unlike a browser a plain client
    /// doesn't retry without it.
    pub http1_only: bool,
    pub pin: TlsPin,
}

/// The TLS version the handshake is restricted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TlsPin {
    #[default]
    Any,
    /// For servers that break on 1.3.
    Tls12,
    /// For servers that require it.
    Tls13,
}

/// One client per resolved proxy and certificate policy, built on first use
/// and reused afterwards so connection pools survive across requests.
#[derive(Debug, Clone)]
pub struct ClientPool {
    tls: TlsOptions,
    clients: Arc<Mutex<HashMap<(ResolvedProxy, bool), Client>>>,
}

impl ClientPool {
    pub fn new(tls: TlsOptions) -> Self {
        Self {
            tls,
            clients: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The client for `proxy` with the pool's global TLS settings, building
    /// and caching it on first use.
    pub fn client_for(&self, proxy: &ResolvedProxy) -> Result<Client, String> {
        self.client_for_with(proxy, None)
    }

    /// The client for `proxy`, overriding whether invalid certificates are
    /// accepted when `accept_invalid_certs` is set. Clients are cached per
    /// proxy and effective certificate policy, so a request-level override
    /// never reuses a connection negotiated with the other policy.
    pub fn client_for_with(
        &self,
        proxy: &ResolvedProxy,
        accept_invalid_certs: Option<bool>,
    ) -> Result<Client, String> {
        let tls = match accept_invalid_certs {
            Some(value) => TlsOptions {
                accept_invalid_certs: value,
                ..self.tls
            },
            None => self.tls,
        };
        let key = (proxy.clone(), tls.accept_invalid_certs);
        if let Some(client) = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
        {
            return Ok(client.clone());
        }
        let client = build_client_with_proxy(tls, proxy)?;
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(clients.entry(key).or_insert(client).clone())
    }
}

/// A client with cookie storage and system/env proxy behaviour, or why reqwest
/// rejected the combination.
///
/// TLS and proxy settings live on the client because it owns the connection
/// pool, so changing them means building a new one.
pub fn try_build_client(options: TlsOptions) -> Result<Client, String> {
    try_build_client_with_proxy(options, &ResolvedProxy::System)
}

/// [`try_build_client`] with an explicit proxy mode: `Off` uses no proxy at
/// all (not even environment variables), `System` reads `HTTP_PROXY`,
/// `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`, and `Custom` uses its endpoint.
pub fn try_build_client_with_proxy(
    options: TlsOptions,
    proxy: &ResolvedProxy,
) -> Result<Client, String> {
    let proxies = proxies_for(proxy)?;
    build_client(options, &proxies)
}

/// The proxies `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` (or their
/// lower-case forms) name, read as reqwest reads them, but never used for
/// [`LOOPBACK`] hosts or those `NO_PROXY` lists. The first that applies to
/// a URL wins, so a scheme's own proxy goes before `ALL_PROXY`.
fn env_proxies() -> Vec<Proxy> {
    let bypass = match first_env(&["NO_PROXY", "no_proxy"]) {
        Some(listed) => format!("{LOOPBACK},{listed}"),
        None => LOOPBACK.to_owned(),
    };
    let proxies = [
        first_env(&["HTTP_PROXY", "http_proxy"]).and_then(|url| Proxy::http(url).ok()),
        first_env(&["HTTPS_PROXY", "https_proxy"]).and_then(|url| Proxy::https(url).ok()),
        first_env(&["ALL_PROXY", "all_proxy"]).and_then(|url| Proxy::all(url).ok()),
    ];
    proxies
        .into_iter()
        .flatten()
        .map(|proxy| proxy.no_proxy(NoProxy::from_string(&bypass)))
        .collect()
}

fn first_env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| std::env::var(name).ok())
}

fn proxies_for(proxy: &ResolvedProxy) -> Result<Vec<Proxy>, String> {
    match proxy {
        ResolvedProxy::Off => Ok(Vec::new()),
        ResolvedProxy::System => Ok(env_proxies()),
        ResolvedProxy::Custom(endpoint) => Ok(vec![custom_proxy(endpoint)?]),
    }
}

fn custom_proxy(endpoint: &ProxyEndpoint) -> Result<Proxy, String> {
    let url = endpoint.url()?;
    if endpoint.auth_enabled && endpoint.protocol.trim().eq_ignore_ascii_case("socks4") {
        return Err("SOCKS4 proxies don't support username/password authentication".to_owned());
    }
    let mut bypass = LOOPBACK.to_owned();
    let listed = endpoint.bypass();
    if !listed.is_empty() {
        bypass.push(',');
        bypass.push_str(&listed);
    }
    let mut proxy = Proxy::all(url.as_str()).map_err(|e| format!("invalid proxy '{url}': {e}"))?;
    proxy = proxy.no_proxy(NoProxy::from_string(&bypass));
    if endpoint.auth_enabled {
        proxy = proxy.basic_auth(&endpoint.username, &endpoint.password);
    }
    Ok(proxy)
}

fn base_builder(options: TlsOptions) -> reqwest::ClientBuilder {
    // Bodies are decoded in `response::read`, behind the size cap.
    // Redirects are followed in `transport`, which strips what they mustn't
    // carry to another host.
    let mut builder = Client::builder()
        .cookie_store(true)
        .redirect(Policy::none())
        .user_agent(USER_AGENT)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        // Disable reqwest's automatic system proxy; the proxy mode decides
        // what is used below.
        .no_proxy();
    if options.accept_invalid_certs {
        builder = builder
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true);
    }
    if options.http1_only {
        builder = builder.http1_only();
    }
    let pinned = match options.pin {
        TlsPin::Any => None,
        TlsPin::Tls12 => Some(Version::TLS_1_2),
        TlsPin::Tls13 => Some(Version::TLS_1_3),
    };
    if let Some(version) = pinned {
        builder = builder.min_tls_version(version).max_tls_version(version);
    }
    builder
}

fn build_client(options: TlsOptions, proxies: &[Proxy]) -> Result<Client, String> {
    let mut builder = base_builder(options);
    for proxy in proxies {
        builder = builder.proxy(proxy.clone());
    }
    builder.build().map_err(|e| e.to_string())
}

/// [`try_build_client_with_proxy`], falling back to default TLS settings (and
/// logging why) when `options` are rejected. Fails only when even those can't
/// be set up, as with a broken system certificate store, or when the proxy
/// configuration itself is invalid.
pub fn build_client_with_proxy(
    options: TlsOptions,
    proxy: &ResolvedProxy,
) -> Result<Client, String> {
    let proxies = proxies_for(proxy)?;
    build_client(options, &proxies).or_else(|err| {
        log::warn!("TLS options rejected ({err}); falling back to the default TLS settings");
        build_client(TlsOptions::default(), &proxies)
    })
}

/// [`try_build_client`], falling back to default TLS settings (and logging
/// why) when `options` are rejected. Fails only when even those can't be
/// set up, as with a broken system certificate store.
pub fn build_client_with(options: TlsOptions) -> Result<Client, String> {
    build_client_with_proxy(options, &ResolvedProxy::System)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(protocol: &str, hostname: &str, port: &str) -> ProxyEndpoint {
        ProxyEndpoint {
            protocol: protocol.to_owned(),
            hostname: hostname.to_owned(),
            port: port.to_owned(),
            username: String::new(),
            password: String::new(),
            auth_enabled: false,
            bypass_proxy: String::new(),
        }
    }

    #[test]
    fn every_option_combination_builds_without_falling_back() {
        for accept_invalid_certs in [false, true] {
            for http1_only in [false, true] {
                for pin in [TlsPin::Any, TlsPin::Tls12, TlsPin::Tls13] {
                    let options = TlsOptions {
                        accept_invalid_certs,
                        http1_only,
                        pin,
                    };
                    assert!(try_build_client(options).is_ok(), "{options:?}");
                }
            }
        }
    }

    #[test]
    fn default_options_are_all_off() {
        assert_eq!(
            TlsOptions::default(),
            TlsOptions {
                accept_invalid_certs: false,
                http1_only: false,
                pin: TlsPin::Any,
            }
        );
    }

    #[test]
    fn every_proxy_mode_and_protocol_builds() {
        let proxies = [
            ResolvedProxy::Off,
            ResolvedProxy::System,
            ResolvedProxy::Custom(endpoint("http", "127.0.0.1", "8080")),
            ResolvedProxy::Custom(endpoint("https", "127.0.0.1", "8443")),
            ResolvedProxy::Custom(endpoint("socks4", "127.0.0.1", "1080")),
            ResolvedProxy::Custom(endpoint("socks5", "127.0.0.1", "1080")),
        ];
        for proxy in proxies {
            assert!(
                try_build_client_with_proxy(TlsOptions::default(), &proxy).is_ok(),
                "{proxy:?}"
            );
        }
        let socks5_auth = ResolvedProxy::Custom(ProxyEndpoint {
            auth_enabled: true,
            username: "ada".into(),
            password: "secret".into(),
            ..endpoint("socks5", "127.0.0.1", "1080")
        });
        assert!(try_build_client_with_proxy(TlsOptions::default(), &socks5_auth).is_ok());
    }

    #[test]
    fn invalid_custom_proxies_fail_with_a_clear_error() {
        let cases = [
            (endpoint("http", "", "8080"), "proxy hostname is empty"),
            (
                endpoint("http", "127.0.0.1", "0"),
                "must be a number between 1 and 65535",
            ),
            (
                endpoint("ftp", "127.0.0.1", "8080"),
                "unknown proxy protocol 'ftp'",
            ),
        ];
        for (endpoint, expected) in cases {
            let proxy = ResolvedProxy::Custom(endpoint);
            let error = try_build_client_with_proxy(TlsOptions::default(), &proxy).unwrap_err();
            assert!(error.contains(expected), "{error}");
            let error = build_client_with_proxy(TlsOptions::default(), &proxy).unwrap_err();
            assert!(
                error.contains(expected),
                "the TLS fallback must not hide a bad proxy: {error}"
            );
        }
        let socks4_auth = ResolvedProxy::Custom(ProxyEndpoint {
            auth_enabled: true,
            username: "ada".into(),
            password: "secret".into(),
            ..endpoint("socks4", "127.0.0.1", "1080")
        });
        let error = build_client_with_proxy(TlsOptions::default(), &socks4_auth).unwrap_err();
        assert!(error.contains("SOCKS4"), "{error}");
    }

    #[test]
    fn the_pool_caches_one_client_per_resolved_proxy() {
        let pool = ClientPool::new(TlsOptions::default());
        let off = ResolvedProxy::Off;
        let custom = ResolvedProxy::Custom(endpoint("http", "127.0.0.1", "8080"));
        pool.client_for(&off).unwrap();
        pool.client_for(&off).unwrap();
        assert_eq!(pool.clients.lock().unwrap().len(), 1);
        pool.client_for(&custom).unwrap();
        assert_eq!(pool.clients.lock().unwrap().len(), 2);
        assert!(
            pool.client_for(&ResolvedProxy::Custom(endpoint("http", "", "1")))
                .is_err()
        );
        assert_eq!(
            pool.clients.lock().unwrap().len(),
            2,
            "failures aren't cached"
        );
    }

    #[test]
    fn the_pool_caches_clients_per_certificate_policy() {
        let pool = ClientPool::new(TlsOptions::default());
        let off = ResolvedProxy::Off;
        pool.client_for(&off).unwrap();
        pool.client_for_with(&off, Some(false)).unwrap();
        assert_eq!(pool.clients.lock().unwrap().len(), 1);
        pool.client_for_with(&off, Some(true)).unwrap();
        pool.client_for_with(&off, Some(true)).unwrap();
        assert_eq!(pool.clients.lock().unwrap().len(), 2);

        let insecure_base = ClientPool::new(TlsOptions {
            accept_invalid_certs: true,
            ..TlsOptions::default()
        });
        insecure_base.client_for(&off).unwrap();
        insecure_base.client_for_with(&off, None).unwrap();
        assert_eq!(insecure_base.clients.lock().unwrap().len(), 1);
        insecure_base.client_for_with(&off, Some(false)).unwrap();
        assert_eq!(insecure_base.clients.lock().unwrap().len(), 2);
    }
}
