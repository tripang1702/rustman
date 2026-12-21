//! Rustman's transport: [`ReqwestTransport`] sends resolved requests over
//! HTTP, decoding bodies itself so the wire headers and sizes survive, and
//! [`websocket`] drives WebSocket connections.

mod auth;
mod aws_v4;
mod client;
mod digest;
mod error;
mod hash;
mod ntlm;
mod oauth2;
mod redirect;
mod request;
mod response;
mod sse;
mod transport;
pub mod websocket;

pub use client::{
    ClientPool, TlsOptions, TlsPin, build_client_with, build_client_with_proxy, try_build_client,
    try_build_client_with_proxy,
};
pub use oauth2::{
    TokenCache, authorization_code_url, ensure_oauth2_token, exchange_authorization_code,
    fetch_oauth2_token, token_is_fresh, token_key,
};
pub use rustman_core::jwt::{make_jwt, make_jwt_at};
pub use sse::{SseEvent, SseParser};
pub use transport::{OpenedResponse, ReqwestTransport, SseStream};
