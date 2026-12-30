use reqwest::{Client, Method, Response};
use rquickjs::{Exception, Object, Result, TypedArray, prelude::*};
use std::{
    cell::{Cell, LazyCell},
    rc::Rc,
};

pub fn install<'js>(native: &Object<'js>) -> Result<()> {
    let client = LazyCell::new(|| Client::builder().build());
    native.set(
        "fetch",
        Func::from(move |ctx: Ctx<'js>, options| {
            let client = client
                .as_ref()
                .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
            request(ctx, client, options)
        }),
    )
}

fn request<'js>(ctx: Ctx<'js>, client: &Client, options: Object<'js>) -> Result<Object<'js>> {
    let url: String = options.get("url")?;
    let method: String = options.get("method")?;
    let method = Method::from_bytes(method.as_bytes())
        .map_err(|_| Exception::throw_type(&ctx, "Invalid HTTP method"))?;
    let mut request = client.request(method, &url);
    for List((name, value)) in options.get::<_, Vec<List<(String, String)>>>("headers")? {
        request = request.header(name, value);
    }
    if let Some(data) = options.get::<_, Option<TypedArray<u8>>>("body")? {
        request = request.body(super::bytes(data)?);
    }

    // One consumer (ReadableStream.pull) owns the response between reads.
    // Cancelling must also interrupt an outstanding send or chunk.
    let body = Rc::new(Cell::new(None::<Response>));
    let (stop, cancel) = async_channel::bounded::<()>(1);
    let handle = Object::new(ctx.clone())?;
    let idle = body.clone();
    handle.set(
        "cancel",
        Func::from(move || {
            stop.close();
            idle.take();
        }),
    )?;

    let waiting = cancel.clone();
    let slot = body.clone();
    let cx = ctx.clone();
    let head = Promise::wrap_future(&ctx, async move {
        let response = tokio::select! {
            biased;
            _ = waiting.recv() => return Err(Exception::throw_message(&cx, "Request cancelled")),
            resp = request.send() => resp.map_err(|e| network_error(&cx, e))?,
        };
        let meta = Object::new(cx.clone())?;
        meta.set("url", response.url().as_str())?;
        meta.set("status", response.status().as_u16())?;
        meta.set(
            "statusText",
            response.status().canonical_reason().unwrap_or_default(),
        )?;
        let headers: Vec<_> = response
            .headers()
            .iter()
            .map(|(name, value)| {
                List((
                    name.as_str(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                ))
            })
            .collect();
        meta.set("headers", headers)?;
        slot.set(Some(response));
        Ok(meta)
    })?;
    handle.set("head", head)?;
    let read = Async(move |ctx: Ctx<'js>| {
        let cancel = cancel.clone();
        let body = body.clone();
        async move {
            let Some(mut response) = body.take() else {
                return Ok(None);
            };
            let chunk = tokio::select! {
                biased;
                _ = cancel.recv() => return Ok(None),
                chunk = response.chunk() => chunk.map_err(|e| network_error(&ctx, e))?,
            };
            let Some(chunk) = chunk else { return Ok(None) };
            body.set(Some(response));
            TypedArray::<u8>::new_copy(ctx, chunk).map(Some)
        }
    });
    handle.set("read", Func::from(read))?;
    Ok(handle)
}

fn network_error(ctx: &Ctx<'_>, error: reqwest::Error) -> rquickjs::Error {
    Exception::throw_type(ctx, &error.without_url().to_string())
}
