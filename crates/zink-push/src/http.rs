//! The hyper edge: plain HTTP/1 for a reverse proxy to terminate TLS in
//! front of (as on the relay). Thin: note the request's shape, call the
//! domain, answer with a status and no body.

use std::convert::Infallible;
use std::sync::Arc;

use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use crate::clock::Clock;
use crate::gateway::{Gateway, Push, WakeRequest};

/// Accept connections until the listener fails. One task per connection.
pub async fn serve<P: Push, C: Clock>(
    listener: TcpListener,
    gateway: Arc<Gateway<P, C>>,
) -> std::io::Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let gateway = gateway.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request| answer(gateway.clone(), request));
            // A connection that errors is the peer's problem; the next one
            // is served regardless.
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

async fn answer<P: Push, C: Clock>(
    gateway: Arc<Gateway<P, C>>,
    request: Request<Incoming>,
) -> Result<Response<Empty<Bytes>>, Infallible> {
    let is_post = request.method() == Method::POST;
    let path = request.uri().path().to_string();
    // Read at most one byte of body: all the gateway needs to know is
    // whether there is one. Anything over the limit errors, which is also
    // "has a body".
    let has_body = match Limited::new(request.into_body(), 1).collect().await {
        Ok(body) => !body.to_bytes().is_empty(),
        Err(_) => true,
    };
    let reply = gateway
        .handle(WakeRequest {
            is_post,
            path: &path,
            has_body,
        })
        .await;
    let status = StatusCode::from_u16(reply.status()).expect("replies map to valid statuses");
    let mut response = Response::new(Empty::new());
    *response.status_mut() = status;
    Ok(response)
}
