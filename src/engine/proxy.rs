//! The way to WhatsApp through a proxy of the device's own: HTTP, HTTPS or SOCKS5.

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::prelude::*;
use reqwest::Url;
use schemars::JsonSchema;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto};
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust_tokio_transport::{BoxedStream, StreamDialer, TokioTransportError};

use crate::core::ApiError;

const WHATSAPP: &str = "https://web.whatsapp.com/";
const PATIENCE: Duration = Duration::from_secs(10);

/// Holds a password, so it is never printed as a whole.
#[derive(Clone, PartialEq)]
pub struct Proxy(Url);

/// Whether WhatsApp can be reached.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Reach {
    pub reachable: bool,
    /// The HTTP status WhatsApp Web answered with.
    pub status: Option<u16>,
    pub took_ms: u64,
    pub error: Option<String>,
}

fn io(text: impl Into<String>) -> io::Error {
    io::Error::other(text.into())
}

fn plain(text: &str) -> String {
    percent_encoding::percent_decode_str(text).decode_utf8_lossy().into_owned()
}

impl Proxy {
    pub fn parse(text: &str) -> Result<Self, ApiError> {
        let known = |u: &Url| matches!(u.scheme(), "http" | "https" | "socks5" | "socks5h") && u.has_host();
        // The address can hold a password, so the answer does not repeat it.
        let wrong = "proxy: write an http, https or socks5 address, such as socks5://user:password@host:1080.";
        let url = Url::parse(text.trim()).ok().filter(known);
        url.map(Self).ok_or_else(|| ApiError::new(400, "VALIDATION_ERROR", wrong))
    }

    /// The address as it is stored.
    pub fn whole(&self) -> &str {
        self.0.as_str()
    }

    /// The address without the name and the password.
    pub fn shown(&self) -> String {
        let mut url = self.0.clone();
        if !url.username().is_empty() || url.password().is_some() {
            let _ = url.set_password(None);
            let _ = url.set_username("***");
        }
        url.as_str().trim_end_matches('/').to_owned()
    }

    fn login(&self) -> Option<(String, String)> {
        let (name, password) = (plain(self.0.username()), plain(self.0.password().unwrap_or_default()));
        (!name.is_empty() || !password.is_empty()).then_some((name, password))
    }

    /// For files and for the version of WhatsApp Web.
    pub(super) fn http(&self) -> anyhow::Result<UreqHttpClient> {
        // The library knows only "socks5", where the proxy looks up the name either way.
        let url = self.0.as_str().trim_end_matches('/').replacen("socks5h://", "socks5://", 1);
        let agent = ureq::Agent::config_builder()
            .proxy(Some(ureq::Proxy::new(&url).map_err(|_| anyhow::anyhow!("the proxy address cannot be used"))?))
            .timeout_connect(Some(PATIENCE))
            .tls_config(UreqHttpClient::tls_config_builder().build())
            .build()
            .new_agent();
        Ok(UreqHttpClient::with_agent(agent))
    }

    /// A connection to `host` with nothing on it yet.
    async fn tunnel(&self, host: &str, port: u16) -> io::Result<BoxedStream> {
        let at = self.0.host_str().unwrap_or_default().trim_matches(['[', ']']).to_owned();
        let own_port = self.0.port_or_known_default().unwrap_or(1080);
        let mut stream = TcpStream::connect((at.as_str(), own_port)).await?;
        stream.set_nodelay(true)?;
        match self.0.scheme() {
            "http" => connect(&mut stream, host, port, self.login()).await?,
            "https" => {
                let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.into() };
                let config = ClientConfig::builder_with_provider(Arc::new(crypto::aws_lc_rs::default_provider()))
                    .with_safe_default_protocol_versions()
                    .map_err(io::Error::other)?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let name = ServerName::try_from(at).map_err(io::Error::other)?;
                let mut stream = tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, stream).await?;
                connect(&mut stream, host, port, self.login()).await?;
                return Ok(Box::new(stream));
            }
            _ => socks(&mut stream, host, port, self.login()).await?,
        }
        Ok(Box::new(stream))
    }
}

async fn connect<S>(stream: &mut S, host: &str, port: u16, login: Option<(String, String)>) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let to = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let mut ask = format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n");
    if let Some((name, password)) = login {
        let secret = BASE64_STANDARD.encode(format!("{name}:{password}"));
        ask.push_str(&format!("Proxy-Authorization: Basic {secret}\r\n"));
    }
    ask.push_str("\r\n");
    stream.write_all(ask.as_bytes()).await?;
    stream.flush().await?;
    // One byte at a time, because what follows the empty line already belongs to WhatsApp.
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        if answer.len() > 16 * 1024 {
            return Err(io("the proxy sent a longer answer than expected"));
        }
        answer.push(stream.read_u8().await?);
    }
    let first = String::from_utf8_lossy(&answer).lines().next().unwrap_or_default().to_owned();
    match first.split(' ').nth(1) {
        Some("200") => Ok(()),
        Some("407") => Err(io("the proxy wants another name or password")),
        _ => Err(io(format!("the proxy refused: {first}"))),
    }
}

async fn socks<S>(stream: &mut S, host: &str, port: u16, login: Option<(String, String)>) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let short = |text: &str| u8::try_from(text.len()).map_err(|_| io("a name for the proxy is too long"));
    stream.write_all(if login.is_some() { &[5, 2, 0, 2] } else { &[5, 1, 0] }).await?;
    stream.flush().await?;
    let mut chosen = [0u8; 2];
    stream.read_exact(&mut chosen).await?;
    match (chosen, login) {
        ([5, 0], _) => {}
        ([5, 2], Some((name, password))) => {
            let mut ask = vec![1, short(&name)?];
            ask.extend(name.as_bytes());
            ask.push(short(&password)?);
            ask.extend(password.as_bytes());
            stream.write_all(&ask).await?;
            stream.flush().await?;
            let mut answer = [0u8; 2];
            stream.read_exact(&mut answer).await?;
            if answer[1] != 0 {
                return Err(io("the proxy wants another name or password"));
            }
        }
        ([5, _], _) => return Err(io("the proxy asks for a name and a password")),
        _ => return Err(io("this is not a SOCKS5 proxy")),
    }
    // The name goes to the proxy as it is, so nothing here looks it up first.
    let mut ask = vec![5, 1, 0, 3, short(host)?];
    ask.extend(host.as_bytes());
    ask.extend(port.to_be_bytes());
    stream.write_all(&ask).await?;
    stream.flush().await?;
    let mut answer = [0u8; 4];
    stream.read_exact(&mut answer).await?;
    if answer[1] != 0 {
        return Err(io(format!("the proxy could not connect (SOCKS5 answer {})", answer[1])));
    }
    let rest = match answer[3] {
        1 => 4,
        4 => 16,
        _ => stream.read_u8().await?.into(),
    };
    let mut bound = vec![0u8; rest + 2];
    stream.read_exact(&mut bound).await.map(drop)
}

#[async_trait]
impl StreamDialer for Proxy {
    async fn dial(&self, host: &str, port: u16) -> Result<BoxedStream, TokioTransportError> {
        self.tunnel(host, port).await.map_err(TokioTransportError::TcpConnect)
    }
}

/// Asks WhatsApp Web for its page, the way the device would go.
pub(super) async fn reach(proxy: Option<&Proxy>) -> Reach {
    let started = Instant::now();
    let answer = async {
        let mut client = reqwest::Client::builder().timeout(PATIENCE).no_proxy();
        if let Some(proxy) = proxy {
            client = client.proxy(reqwest::Proxy::all(proxy.whole())?);
        }
        client.build()?.get(WHATSAPP).send().await
    };
    let answer = answer.await;
    let took_ms = started.elapsed().as_millis() as u64;
    match answer {
        Ok(answer) => Reach { reachable: true, status: Some(answer.status().as_u16()), took_ms, error: None },
        Err(e) => {
            // The innermost cause, because the outer text only says that sending failed.
            let e = e.without_url();
            let mut cause: &dyn std::error::Error = &e;
            while let Some(inner) = cause.source() {
                cause = inner;
            }
            Reach { reachable: false, status: None, took_ms, error: Some(cause.to_string()) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn a_shown_address_has_no_secret() {
        let proxy = Proxy::parse("socks5://sales:s3cret@10.0.0.1:1080").unwrap();
        assert_eq!(proxy.shown(), "socks5://***@10.0.0.1:1080");
        assert_eq!(Proxy::parse("http://10.0.0.1:3128").unwrap().shown(), "http://10.0.0.1:3128");
        let refused = Proxy::parse("ftp://sales:s3cret@10.0.0.1").err().unwrap();
        assert!(!refused.message.contains("s3cret"));
    }

    /// A proxy that wants `sales` and `s3cret`, then answers as if it were the other side.
    async fn proxy(socks: bool) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                if socks {
                    let mut hello = [0u8; 4];
                    s.read_exact(&mut hello).await.unwrap();
                    s.write_all(&[5, 2]).await.unwrap();
                    let mut login = [0u8; 14];
                    s.read_exact(&mut login).await.unwrap();
                    let fine = &login[..] == b"\x01\x05sales\x06s3cret";
                    s.write_all(&[1, u8::from(!fine)]).await.unwrap();
                    if !fine {
                        continue;
                    }
                    let mut ask = [0u8; 4 + 1 + 15 + 2];
                    s.read_exact(&mut ask).await.unwrap();
                    assert_eq!(&ask[5..20], b"web.example.com");
                    s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
                } else {
                    let mut ask = Vec::new();
                    while !ask.ends_with(b"\r\n\r\n") {
                        ask.push(s.read_u8().await.unwrap());
                    }
                    let ask = String::from_utf8(ask).unwrap();
                    assert!(ask.starts_with("CONNECT web.example.com:443 HTTP/1.1\r\n"));
                    if !ask.contains(&BASE64_STANDARD.encode("sales:s3cret")) {
                        s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n").await.unwrap();
                        continue;
                    }
                    s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
                }
                s.write_all(b"hello").await.unwrap();
            }
        });
        port
    }

    #[tokio::test]
    async fn both_kinds_of_proxy_carry_the_connection() {
        for (scheme, socks) in [("http", false), ("socks5", true)] {
            let port = proxy(socks).await;
            let way = Proxy::parse(&format!("{scheme}://sales:s3cret@127.0.0.1:{port}")).unwrap();
            let mut stream = way.tunnel("web.example.com", 443).await.unwrap();
            let mut hello = [0u8; 5];
            stream.read_exact(&mut hello).await.unwrap();
            assert_eq!(&hello, b"hello", "{scheme}");
            let wrong = Proxy::parse(&format!("{scheme}://sales:wrong1@127.0.0.1:{port}")).unwrap();
            let refused = wrong.tunnel("web.example.com", 443).await.err().unwrap().to_string();
            assert!(refused.contains("another name or password"), "{scheme}: {refused}");
        }
    }
}
