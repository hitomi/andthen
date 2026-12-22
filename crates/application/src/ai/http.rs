//! One attempt sends a frozen request to its original authority. Never forward
//! a redirect, log the request or return raw network/provider diagnostics.
use andthen_core::{
    completion::{Decoder, Status},
    intelligence::transport::{IDLE_SECONDS, allows_server, loopback_host, valid_key},
};
use async_channel::Sender;
use reqwest::{
    Client, Url,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tokio::time::timeout;

const INVALID_URL: u16 = 8;
const INVALID_KEY: u16 = 9;
const NETWORK: u16 = 10;
const TIMEOUT: u16 = 11;
const PROVIDER_INVALID: u16 = 13;

pub(super) fn destination(raw: &str) -> Option<Url> {
    // The URL parser normalizes several authority spellings, notably numeric
    // IPv4 aliases and empty port/user fields. Validate those before parsing.
    let (_, rest) = raw.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || authority.is_empty()
        || authority.contains(['@', '%'])
        || authority.ends_with(':')
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    if !allows_server(url.scheme(), host)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    if url.scheme() == "http" {
        let literal = if authority.ends_with(']') {
            authority
        } else {
            authority
                .rsplit_once(':')
                .map_or(authority, |(name, _)| name)
        };
        if !literal.eq_ignore_ascii_case(host) {
            return None;
        }
    }
    Some(url)
}

fn code(status: Status) -> u16 {
    match status {
        Status::More => 0,
        Status::Done => 1,
        Status::Malformed => 2,
        Status::Service => 3,
        Status::EventError => 4,
        Status::Incomplete => 5,
        Status::Empty => 6,
        Status::Interrupted => 7,
        // Never suggest retrying without direct answer on an in-band error.
        Status::Http(400 | 422) => PROVIDER_INVALID,
        Status::Http(code) => code,
    }
}

async fn line(decoder: &mut Decoder, emit: &Sender<(u16, String)>, value: Option<&str>) -> u16 {
    let update = decoder.push(value);
    if !update.fragment.is_empty() && emit.send((0, update.fragment.to_owned())).await.is_err() {
        return code(Status::Interrupted);
    }
    code(update.status)
}

#[derive(Default)]
struct Lines {
    decoder: Decoder,
    buffer: Vec<u8>,
    cr: bool,
}
impl Lines {
    async fn flush(&mut self, emit: &Sender<(u16, String)>) -> u16 {
        let Ok(value) = std::str::from_utf8(&self.buffer) else {
            return code(Status::Malformed);
        };
        let status = line(&mut self.decoder, emit, Some(value)).await;
        self.buffer.clear();
        status
    }

    // Decode UTF-8 only after reassembling a line. The transport may split
    // both a CJK scalar and the CRLF that ends its event across packets.
    async fn push(&mut self, input: &[u8], emit: &Sender<(u16, String)>) -> u16 {
        for &byte in input {
            let previous_cr = std::mem::replace(&mut self.cr, byte == b'\r');
            match byte {
                b'\n' if previous_cr => continue,
                b'\n' | b'\r' => {
                    let status = self.flush(emit).await;
                    if status != 0 {
                        return status;
                    }
                }
                _ => self.buffer.push(byte),
            }
        }
        0
    }

    async fn finish(mut self, emit: &Sender<(u16, String)>) -> u16 {
        if !self.buffer.is_empty() {
            let status = self.flush(emit).await;
            if status != 0 {
                return status;
            }
        }
        line(&mut self.decoder, emit, None).await
    }
}

fn failure(error: reqwest::Error) -> u16 {
    if error.is_timeout() { TIMEOUT } else { NETWORK }
}

pub async fn run(url: String, key: String, body: Vec<u8>, emit: Sender<(u16, String)>) -> u16 {
    attempt(
        url,
        key,
        body,
        emit,
        Duration::from_secs(IDLE_SECONDS.into()),
    )
    .await
}

async fn attempt(
    url: String,
    key: String,
    body: Vec<u8>,
    emit: Sender<(u16, String)>,
    idle: Duration,
) -> u16 {
    let Some(url) = destination(&url) else {
        return INVALID_URL;
    };
    if !valid_key(&key) {
        return INVALID_KEY;
    }
    if emit.is_closed() {
        return code(Status::Interrupted);
    }
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .retry(reqwest::retry::never());
    if url.host_str().is_some_and(loopback_host) {
        // Neither system proxy settings nor a custom DNS entry may turn a
        // local HTTP model request into an off-device transmission.
        let addrs = [
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
        ];
        builder = builder.no_proxy().resolve_to_addrs("localhost", &addrs);
    }
    // A fresh client with no cookie store cannot replay a prior provider's
    // cookies. There is no total timeout on a healthy streaming answer.
    let Ok(client) = builder.build() else {
        return NETWORK;
    };
    let mut request = client
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "text/event-stream, application/json")
        .body(body);
    if !key.is_empty() {
        let Ok(mut value) = HeaderValue::from_maybe_shared(format!("Bearer {key}")) else {
            return INVALID_KEY;
        };
        value.set_sensitive(true);
        request = request.header(AUTHORIZATION, value);
    }
    drop(key);
    let mut response = match timeout(idle, request.send()).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => return failure(error),
        Err(_) => return TIMEOUT,
    };
    match response.status().as_u16() {
        200..=299 => (),
        status @ 300..=599 => return status,
        _ => return NETWORK,
    }
    let mut stream = Lines::default();
    loop {
        if emit.is_closed() {
            return code(Status::Interrupted);
        }
        let chunk = match timeout(idle, response.chunk()).await {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => return stream.finish(&emit).await,
            Ok(Err(error)) => return failure(error),
            Err(_) => return TIMEOUT,
        };
        let status = stream.push(&chunk, &emit).await;
        if status != 0 {
            return status;
        }
    }
}

#[cfg(test)]
mod tests;
