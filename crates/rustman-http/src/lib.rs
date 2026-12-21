//! Rustman's transport: [`ReqwestTransport`] sends resolved requests over
//! HTTP, decoding bodies itself so the wire headers and sizes survive, and
//! [`websocket`] drives WebSocket connections.

mod auth;
mod aws_v4;
mod client;
mod error;
mod oauth2;
mod redirect;
mod request;
mod response;
mod sse;
mod transport;
pub mod websocket;

pub use client::{TlsOptions, TlsPin, build_client_with, try_build_client};
pub use oauth2::{TokenCache, ensure_oauth2_token, fetch_oauth2_token, token_is_fresh, token_key};
pub use rustman_core::jwt::{make_jwt, make_jwt_at};
pub use sse::{SseEvent, SseParser};
pub use transport::{OpenedResponse, ReqwestTransport, SseStream};
