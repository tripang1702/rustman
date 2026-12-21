//! Proxy settings shared by the app, the runner and the CLI.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The proxy protocols the UI offers.
pub const PROXY_PROTOCOLS: [&str; 4] = ["http", "https", "socks4", "socks5"];

/// App-wide proxy settings (Settings → Network & TLS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings {
    pub mode: GlobalProxyMode,
    pub protocol: String,
    pub hostname: String,
    pub port: String,
    pub username: String,
    pub password: String,
    pub auth_enabled: bool,
    pub bypass_proxy: String,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            mode: GlobalProxyMode::System,
            protocol: "http".to_owned(),
            hostname: String::new(),
            port: String::new(),
            username: String::new(),
            password: String::new(),
            auth_enabled: false,
            bypass_proxy: String::new(),
        }
    }
}

impl ProxySettings {
    /// Whether this is the stock System configuration, so a session can omit
    /// it.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The proxy every request inherits unless its collection overrides it.
    pub fn resolve(&self) -> ResolvedProxy {
        match self.mode {
            GlobalProxyMode::Off => ResolvedProxy::Off,
            GlobalProxyMode::System => ResolvedProxy::System,
            GlobalProxyMode::Custom => ResolvedProxy::Custom(ProxyEndpoint {
                protocol: self.protocol.clone(),
                hostname: self.hostname.clone(),
                port: self.port.clone(),
                username: self.username.clone(),
                password: self.password.clone(),
                auth_enabled: self.auth_enabled,
                bypass_proxy: self.bypass_proxy.clone(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GlobalProxyMode {
    Off,
    #[default]
    System,
    Custom,
}

impl GlobalProxyMode {
    pub const ALL: [Self; 3] = [Self::System, Self::Custom, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::System => "System",
            Self::Custom => "Custom",
        }
    }
}

impl fmt::Display for GlobalProxyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The proxy a request actually uses, after collection and global settings
/// have been combined.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum ResolvedProxy {
    /// No proxy at all, not even environment or system proxies.
    Off,
    /// `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`.
    #[default]
    System,
    Custom(ProxyEndpoint),
}

/// A proxy server configured by hand.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyEndpoint {
    pub protocol: String,
    pub hostname: String,
    pub port: String,
    pub username: String,
    pub password: String,
    pub auth_enabled: bool,
    pub bypass_proxy: String,
}

impl ProxyEndpoint {
    /// The proxy URL, without credentials, for the HTTP client. Fails with a
    /// message for the user when the protocol, host or port is unusable.
    pub fn url(&self) -> Result<String, String> {
        let protocol = self.protocol.trim().to_ascii_lowercase();
        if !PROXY_PROTOCOLS.contains(&protocol.as_str()) {
            return Err(format!("unknown proxy protocol '{protocol}'"));
        }
        let host = self.hostname.trim();
        if host.is_empty() {
            return Err("proxy hostname is empty".to_owned());
        }
        if host.chars().any(char::is_whitespace)
            || host.contains("://")
            || host.contains('@')
            || host.contains('/')
            || host.contains('?')
            || host.contains('#')
        {
            return Err(format!("proxy hostname '{host}' isn't valid"));
        }
        let port_text = self.port.trim();
        let port: u16 = port_text
            .parse()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| {
                format!("proxy port '{port_text}' must be a number between 1 and 65535")
            })?;
        let bracketed = host.starts_with('[') && host.ends_with(']');
        let host = if host.contains(':') && !bracketed {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        Ok(format!("{protocol}://{host}:{port}"))
    }

    /// The user's bypass list, trimmed. The transport also always bypasses
    /// loopback hosts.
    pub fn bypass(&self) -> String {
        self.bypass_proxy.trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_are_system_and_unserialized_when_untouched() {
        let settings = ProxySettings::default();
        assert!(settings.is_default());
        assert_eq!(settings.resolve(), ResolvedProxy::System);
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains("\"mode\":\"system\""), "{json}");
        let custom = ProxySettings {
            mode: GlobalProxyMode::Off,
            ..ProxySettings::default()
        };
        assert!(!custom.is_default());
        assert_eq!(custom.resolve(), ResolvedProxy::Off);
    }

    #[test]
    fn custom_settings_resolve_to_a_proxy_endpoint() {
        let settings = ProxySettings {
            mode: GlobalProxyMode::Custom,
            protocol: "socks5".into(),
            hostname: "proxy.test".into(),
            port: "1080".into(),
            username: "ada".into(),
            password: "secret".into(),
            auth_enabled: true,
            bypass_proxy: "*.internal".into(),
        };
        assert_eq!(
            settings.resolve(),
            ResolvedProxy::Custom(ProxyEndpoint {
                protocol: "socks5".into(),
                hostname: "proxy.test".into(),
                port: "1080".into(),
                username: "ada".into(),
                password: "secret".into(),
                auth_enabled: true,
                bypass_proxy: "*.internal".into(),
            })
        );
    }

    #[test]
    fn proxy_urls_cover_schemes_ports_and_ipv6() {
        let endpoint = |protocol: &str, host: &str, port: &str| ProxyEndpoint {
            protocol: protocol.into(),
            hostname: host.into(),
            port: port.into(),
            username: String::new(),
            password: String::new(),
            auth_enabled: false,
            bypass_proxy: String::new(),
        };
        assert_eq!(
            endpoint("http", "proxy.internal", "8080").url().unwrap(),
            "http://proxy.internal:8080"
        );
        assert_eq!(
            endpoint("HTTPS", "proxy.internal", " 8443 ").url().unwrap(),
            "https://proxy.internal:8443"
        );
        assert_eq!(
            endpoint("socks5", "::1", "1080").url().unwrap(),
            "socks5://[::1]:1080"
        );
        assert_eq!(
            endpoint("socks4", "[::1]", "1080").url().unwrap(),
            "socks4://[::1]:1080"
        );
        assert!(endpoint("ftp", "proxy.internal", "21").url().is_err());
        assert!(endpoint("http", "", "8080").url().is_err());
        assert!(endpoint("http", "proxy internal", "8080").url().is_err());
        assert!(endpoint("http", "http://proxy", "8080").url().is_err());
        assert!(endpoint("http", "proxy/path", "8080").url().is_err());
        assert!(endpoint("http", "user@proxy", "8080").url().is_err());
        assert!(endpoint("http", "proxy.internal", "").url().is_err());
        assert!(endpoint("http", "proxy.internal", "0").url().is_err());
        assert!(endpoint("http", "proxy.internal", "70000").url().is_err());
        assert!(endpoint("http", "proxy.internal", "abc").url().is_err());
    }
}
