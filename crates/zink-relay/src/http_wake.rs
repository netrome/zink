//! The HTTP adapter for the [`Wake`] port: one empty POST to the wake URL.
//!
//! The URL comes from a client, so this is where the relay makes a request
//! to an address a stranger chose. Policy has already vetted the string
//! (`WakePolicy::target`); what only shows up at connect time is enforced
//! here: redirects are never followed, and outside the dev policy a host
//! name that resolves to a non-public address is refused.

use std::net::SocketAddr;
use std::sync::Arc;

use reqwest::StatusCode;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect;

use crate::wake::{Wake, WakeOutcome, WakePolicy, WakeTarget, is_public};

#[derive(Debug, Clone)]
pub struct HttpWake {
    client: reqwest::Client,
}

impl HttpWake {
    /// A sender enforcing what `policy` needs enforced at connect time.
    pub fn new(policy: &WakePolicy) -> Result<Self, reqwest::Error> {
        // reqwest is built without a bundled crypto provider (as iroh
        // builds it); ring is the one this binary already carries. An
        // already-installed default is left alone.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy();
        if policy.public_only() {
            builder = builder.dns_resolver(Arc::new(PublicOnly));
        }
        Ok(Self {
            client: builder.build()?,
        })
    }
}

impl Wake for HttpWake {
    async fn wake(&self, target: &WakeTarget) -> WakeOutcome {
        // No body: the wake is content-free by construction. The explicit
        // zero length is for servers that answer a bare POST with 411.
        let request = self
            .client
            .post(target.url().clone())
            .header(reqwest::header::CONTENT_LENGTH, "0");
        match request.send().await {
            Ok(response) if response.status() == StatusCode::GONE => WakeOutcome::Gone,
            Ok(response) if response.status().is_success() => WakeOutcome::Sent,
            Ok(response) => WakeOutcome::Failed(format!("status {}", response.status())),
            // The URL carries a push token; keep it out of the error text.
            Err(error) => WakeOutcome::Failed(error.without_url().to_string()),
        }
    }
}

/// Resolves a host name and keeps only its public addresses, so a name
/// pointing at loopback or the relay's LAN connects nowhere.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let public: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|addr| is_public(addr.ip()))
                .collect();
            if public.is_empty() {
                return Err("host has no public address".into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zink_protocol::WakeUrl;

    use super::*;

    /// A one-request HTTP server on loopback: answers `status`, hands back
    /// the request it read.
    async fn serve_once(status: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0, "connection closed mid-request");
                request.extend_from_slice(&buf[..n]);
            }
            let response = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\n\r\n");
            stream.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        (format!("http://{addr}/fcm/token"), served)
    }

    fn dev_target(url: &str) -> WakeTarget {
        WakePolicy::Dev.target(&WakeUrl::new(url).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn wake__should_post_the_path_with_an_empty_body() {
        // Given
        let (url, served) = serve_once("204 No Content").await;
        let sender = HttpWake::new(&WakePolicy::Dev).unwrap();

        // When
        let outcome = sender.wake(&dev_target(&url)).await;

        // Then
        assert_eq!(outcome, WakeOutcome::Sent);
        let request = served.await.unwrap().to_ascii_lowercase();
        assert!(
            request.starts_with("post /fcm/token http/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\ncontent-length: 0\r\n"), "{request}");
        assert!(request.ends_with("\r\n\r\n"), "{request}");
    }

    #[tokio::test]
    async fn wake__should_report_gone_for_a_410() {
        // Given
        let (url, _served) = serve_once("410 Gone").await;
        let sender = HttpWake::new(&WakePolicy::Dev).unwrap();

        // When / Then
        assert_eq!(sender.wake(&dev_target(&url)).await, WakeOutcome::Gone);
    }

    #[tokio::test]
    async fn wake__should_fail_without_following_a_redirect() {
        // Given
        let (url, _served) =
            serve_once("307 Temporary Redirect\r\nlocation: http://127.0.0.1:1/").await;
        let sender = HttpWake::new(&WakePolicy::Dev).unwrap();

        // When / Then
        assert_eq!(
            sender.wake(&dev_target(&url)).await,
            WakeOutcome::Failed("status 307 Temporary Redirect".to_string())
        );
    }

    #[tokio::test]
    async fn wake__should_refuse_a_name_that_resolves_to_loopback() {
        // Given: a name the string-level policy cannot see through. The
        // listener would answer 204 if the request ever arrived.
        let (url, served) = serve_once("204 No Content").await;
        let url = url
            .replace("127.0.0.1", "localhost")
            .replace("http:", "https:");
        let target = WakePolicy::Public
            .target(&WakeUrl::new(url).unwrap())
            .unwrap();
        let sender = HttpWake::new(&WakePolicy::Public).unwrap();

        // When
        let outcome = sender.wake(&target).await;

        // Then
        assert!(matches!(outcome, WakeOutcome::Failed(_)), "{outcome:?}");
        assert!(!served.is_finished());
        served.abort();
    }
}
