//! A time limit for S3's quick requests (listings, lookups, deletes), which the SDK doesn't have.
//!
//! A request sent on a connection that died without closing (the network or VPN changed, the
//! computer slept, a provider dropped an idle one) never gets an answer, and nothing ends it: a
//! folder sync then sat at "Checking" for good, and Pause couldn't free it. The SDK's own
//! `read_timeout` can't be used, because it covers sending the body too, and uploading one big
//! part can rightly take many minutes on a slow line.
//!
//! So the shared HTTPS client is wrapped: a request with no file in it must have its answer's
//! headers within [`QUICK`], or it fails as a timeout. The SDK retries timeouts by itself, on
//! a new connection (the dead one goes with the dropped request). Uploads, server-side copies and
//! finishing a multipart upload are left alone: those can take as long as they take.
use std::time::Duration;

use aws_sdk_s3::config::{HttpClient, SharedHttpClient};
use aws_smithy_runtime_api::client::http::{HttpConnector, HttpConnectorFuture, HttpConnectorSettings, SharedHttpConnector};
use aws_smithy_runtime_api::client::orchestrator::HttpRequest;
use aws_smithy_runtime_api::client::result::ConnectorError;
use aws_smithy_runtime_api::client::runtime_components::RuntimeComponents;

/// How long a quick request may wait for its answer to start. A page of 1,000 keys takes a
/// second or two; a busy server can take a few more.
pub const QUICK: Duration = Duration::from_secs(30);

/// Bodies up to this size are request details (a batch delete's key list), not files.
const SMALL_BODY: u64 = 256 * 1024;

/// Whether `req` is one of the quick ones: no file going up, and nothing the server works on
/// for long before it answers.
pub fn is_quick(method: &str, uri: &str, copy_source: bool, body_len: Option<u64>) -> bool {
    // CopyObject / UploadPartCopy: the server copies before it answers
    if copy_source {
        return false;
    }
    let query = uri.split_once('?').map_or("", |(_, q)| q);
    let has = |name: &str| query.split('&').any(|p| p == name || p.starts_with(&format!("{name}=")));
    match method {
        "GET" | "HEAD" | "DELETE" => true,
        // a part or a whole file
        "PUT" => body_len.is_some_and(|n| n <= SMALL_BODY) && !has("partNumber"),
        // CompleteMultipartUpload joins the parts first; DeleteObjects is a small list
        "POST" => !has("uploadId") && body_len.is_some_and(|n| n <= SMALL_BODY),
        _ => false,
    }
}

#[derive(Debug)]
struct Limited {
    inner: SharedHttpConnector,
    limit: Duration,
}

impl HttpConnector for Limited {
    fn call(&self, req: HttpRequest) -> HttpConnectorFuture {
        let quick = is_quick(req.method(), req.uri(), req.headers().contains_key("x-amz-copy-source"), req.body().content_length());
        let fut = self.inner.call(req);
        if !quick {
            return fut;
        }
        let limit = self.limit;
        HttpConnectorFuture::new(async move {
            match tokio::time::timeout(limit, fut).await {
                Ok(r) => r,
                Err(_) => Err(ConnectorError::timeout(format!("no answer within {} s", limit.as_secs()).into())),
            }
        })
    }
}

#[derive(Debug)]
struct LimitedClient {
    inner: SharedHttpClient,
    limit: Duration,
}

impl HttpClient for LimitedClient {
    fn http_connector(&self, settings: &HttpConnectorSettings, components: &RuntimeComponents) -> SharedHttpConnector {
        SharedHttpConnector::new(Limited { inner: self.inner.http_connector(settings, components), limit: self.limit })
    }
}

/// `inner`, with quick requests limited to `limit`.
pub fn limited(inner: SharedHttpClient, limit: Duration) -> SharedHttpClient {
    SharedHttpClient::new(LimitedClient { inner, limit })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_lookups_and_deletes_are_quick() {
        assert!(is_quick("GET", "https://s3.example.com/b?list-type=2&prefix=Documents%2F", false, Some(0)));
        assert!(is_quick("HEAD", "https://s3.example.com/b/a.txt", false, None));
        assert!(is_quick("DELETE", "https://s3.example.com/b/a.txt", false, Some(0)));
        assert!(is_quick("POST", "https://s3.example.com/b?delete", false, Some(4_000)));
        // a download: only until its headers arrive, the body streams after
        assert!(is_quick("GET", "https://s3.example.com/b/big.mov", false, Some(0)));
        // starting a multipart upload, and a small file
        assert!(is_quick("POST", "https://s3.example.com/b/big.mov?uploads", false, Some(0)));
        assert!(is_quick("PUT", "https://s3.example.com/b/notes.txt", false, Some(2_000)));
    }

    #[test]
    fn uploads_copies_and_completing_take_as_long_as_they_take() {
        assert!(!is_quick("PUT", "https://s3.example.com/b/big.mov", false, Some(64 << 20)));
        assert!(!is_quick("PUT", "https://s3.example.com/b/big.mov?partNumber=3&uploadId=x", false, Some(1_000)));
        assert!(!is_quick("PUT", "https://s3.example.com/b/stream.bin", false, None));
        assert!(!is_quick("PUT", "https://s3.example.com/b/copy.mov", true, Some(0)));
        assert!(!is_quick("POST", "https://s3.example.com/b/big.mov?uploadId=x", false, Some(500)));
    }

    /// The real SDK against a server that takes the connection and never answers (a connection
    /// that died without closing): the listing fails as a timeout after its retries, instead of
    /// waiting for good.
    #[tokio::test]
    async fn a_listing_on_a_dead_connection_ends() {
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = silent.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = silent.accept().await {
                held.push(sock);
            }
        });
        let http = limited(aws_smithy_http_client::Builder::new().build_http(), Duration::from_millis(300));
        let conf = aws_sdk_s3::config::Builder::new()
            .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
            .http_client(http)
            .credentials_provider(aws_sdk_s3::config::Credentials::new("k", "s", None, None, "test"))
            .region(aws_sdk_s3::config::Region::new("us-east-1"))
            .endpoint_url(format!("http://{addr}"))
            .force_path_style(true)
            .build();
        let client = aws_sdk_s3::Client::from_conf(conf);
        let started = std::time::Instant::now();
        let r = tokio::time::timeout(Duration::from_secs(20), client.list_objects_v2().bucket("b").send()).await;
        let err = r.expect("ended by itself").unwrap_err();
        assert!(format!("{}", aws_sdk_s3::error::DisplayErrorContext(&err)).contains("no answer within"), "{err:?}");
        // three attempts by the SDK's standard retry, each cut off at the limit
        assert!(started.elapsed() >= Duration::from_millis(900), "retried: {:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_request_that_gets_no_answer_fails_as_a_timeout() {
        #[derive(Debug)]
        struct Silent;
        impl HttpConnector for Silent {
            fn call(&self, _: HttpRequest) -> HttpConnectorFuture {
                HttpConnectorFuture::new(std::future::pending())
            }
        }
        let c = Limited { inner: SharedHttpConnector::new(Silent), limit: Duration::from_millis(50) };
        let req = HttpRequest::get("https://s3.example.com/b?list-type=2").unwrap();
        let err = c.call(req).await.unwrap_err();
        assert!(err.is_timeout(), "{err:?}");
    }
}
