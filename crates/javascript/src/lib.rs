//! Inspect or call an ES module in a fresh QuickJS context.
mod fetch;
mod websocket;

use anyhow::Result;
use quickjs_jit_stdlib as stdlib;
use rquickjs::{
    Array, AsyncContext, AsyncRuntime, Ctx, Exception, Function, Module, Object, TypedArray,
    loader::{BuiltinLoader, BuiltinResolver},
    object::Accessor,
    prelude::*,
    promise::MaybePromise,
};
use serde_json::Value;
use std::time::Duration;

/// Evaluate declarations without calling the script's default function.
pub async fn describe(source: impl Into<String>) -> Result<Value> {
    run(source.into(), None, |_| {}).await
}

/// A computed argument property, evaluated on first access by the script.
pub struct Getter {
    pub object: &'static str,
    pub key: &'static str,
    pub enumerable: bool,
    pub read: Box<dyn Fn() -> Result<Value> + Send>,
}

#[derive(Default)]
pub struct Call {
    pub export: String,
    pub args: Value,
    pub globals: Value,
    pub getters: Vec<Getter>,
}

impl Call {
    /// Dropping the future interrupts the worker, including outstanding I/O.
    pub async fn run(
        self,
        source: impl Into<String>,
        emit: impl Fn(String) + Send + 'static,
    ) -> Result<Value> {
        run(source.into(), Some(self), emit).await
    }
}

async fn run(
    source: String,
    call: Option<Call>,
    emit: impl Fn(String) + Send + 'static,
) -> Result<Value> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("quickjs".into())
        .spawn(move || {
            let result = execute(source, call, &tx, emit);
            let _ = tx.try_send(result);
        })?;
    rx.recv().await?
}

fn execute(
    source: String,
    call: Option<Call>,
    tx: &async_channel::Sender<Result<Value>>,
    emit: impl Fn(String) + 'static,
) -> Result<Value> {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let runtime = AsyncRuntime::new()?;
    let stop = tx.clone();
    executor.block_on(async {
        // Interrupt CPU-bound code as well as scripts waiting on network I/O.
        runtime
            .set_interrupt_handler(Some(Box::new(move || stop.is_closed())))
            .await;
        let errors = tx.clone();
        let report = move |error: String| {
            // A callback can fail while main is still waiting for it to resolve.
            let _ = errors.try_send(Err(anyhow::anyhow!(error)));
            errors.close();
        };
        tokio::select! {
            _ = tx.closed() => Ok(Value::Null),
            result = evaluate_module(&runtime, source, call, emit, report) => result,
        }
    })
}

async fn evaluate_module(
    runtime: &AsyncRuntime,
    source: String,
    call: Option<Call>,
    emit: impl Fn(String) + 'static,
    report: impl Fn(String) + 'static,
) -> Result<Value> {
    let mut resolver = BuiltinResolver::default();
    let mut loader = BuiltinLoader::default();
    for (name, source) in [
        (
            "andthen",
            "export const variables = { get: globalThis.__andthenGet }",
        ),
        ("andthen/net", include_str!("net.js")),
        (
            "eventsource-parser/parse.js",
            include_str!("../vendor/eventsource-parser/parse.js"),
        ),
        (
            "eventsource-parser/errors.js",
            include_str!("../vendor/eventsource-parser/errors.js"),
        ),
    ] {
        resolver.add_module(name);
        loader.add_module(name, source);
    }
    runtime.set_loader(resolver, loader).await;
    let context = AsyncContext::full(runtime).await?;
    let json = context
        .async_with(async |ctx| {
            let native = Object::new(ctx.clone())?;
            native.set("report", Func::from(report))?;
            ctx.globals().set("emit", Func::from(emit))?;
            evaluate(&ctx, source, call, native)
                .await
                .catch(&ctx)
                .map_err(|e| anyhow::anyhow!("{e}"))
        })
        .await?;
    Ok(serde_json::from_str(&json)?)
}

async fn evaluate<'js>(
    ctx: &Ctx<'js>,
    source: String,
    mut call: Option<Call>,
    native: Object<'js>,
) -> rquickjs::Result<String> {
    stdlib::exceptions::init(ctx)?;
    stdlib::events::init(ctx)?;
    stdlib::abort::init(ctx)?;
    stdlib::url::init(ctx)?;
    stdlib::stream_web::init(ctx)?;

    stdlib::buffer::init(ctx)?;
    fetch::install(&native)?;
    native.set("ws_open", Func::from(websocket::open))?;
    native.set(
        "utf8_encode",
        Func::from(|ctx, text: String| TypedArray::new(ctx, text.into_bytes())),
    )?;
    native.set("decoder", Func::from(decoder))?;
    native.set(
        "sleep",
        Func::from(|ctx: Ctx<'js>, ms: u32| {
            let (sleep, cancel) = futures_util::future::abortable(tokio::time::sleep(
                Duration::from_millis(ms.into()),
            ));
            let done = Promise::wrap_future(&ctx, async move { sleep.await.is_ok() })?;
            Ok::<_, rquickjs::Error>(List((done, Func::from(move || cancel.abort()))))
        }),
    )?;
    let install: Function = ctx.eval(include_str!("prelude.js"))?;
    install.call::<_, ()>((native, ctx.globals()))?;

    let globals = call.as_mut().map(|c| c.globals.take()).unwrap_or_default();
    ctx.globals().set(
        "__andthenGet",
        Func::from(move |name: String| globals.get(name)?.as_str().map(str::to_owned)),
    )?;
    let (module, ready) = Module::declare(ctx.clone(), "main.js", source)?.eval()?;
    ready.into_future::<()>().await?;
    let export = call.as_ref().map_or("default", |c| c.export.as_str());
    let function: Function = module.get(export).map_err(|_| {
        Exception::throw_type(ctx, &format!("Expected a function exported as {export}"))
    })?;
    let value = if let Some(call) = call {
        let args = ctx.json_parse(call.args.to_string())?;
        for Getter {
            object,
            key,
            enumerable,
            read,
        } in call.getters
        {
            let target: Object = args.get::<Object>()?.get(object)?;
            let get = Accessor::from(move |ctx: Ctx<'js>, This(this): This<Object<'js>>| {
                let value = read().map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                let value = ctx.json_parse(value.to_string())?;
                this.prop(key, value.clone())?;
                Ok::<_, rquickjs::Error>(value)
            })
            .configurable();
            target.prop(key, if enumerable { get.enumerable() } else { get })?;
        }
        let result: MaybePromise = function.call((args,))?;
        result.into_future::<rquickjs::Value>().await?
    } else {
        let info = Object::new(ctx.clone())?;
        let meta: Option<Object> = module.get("meta")?;
        let presets: Option<Array> = module.get("presets")?;
        info.set(
            "meta",
            meta.map(Object::into_value)
                .unwrap_or_else(|| rquickjs::Value::new_null(ctx.clone())),
        )?;
        info.set("presets", presets.unwrap_or(Array::new(ctx.clone())?))?;
        info.into_value()
    };
    match ctx.json_stringify(value)? {
        Some(json) => json.to_string(),
        None => Ok("null".into()),
    }
}

// Copy synchronously before any JS call can detach or resize the backing store.
fn bytes(array: TypedArray<'_, u8>) -> rquickjs::Result<Vec<u8>> {
    unsafe { array.as_bytes() }
        .map(<[u8]>::to_vec)
        .ok_or_else(|| Exception::throw_type(array.ctx(), "Detached buffer"))
}

fn decoder(ctx: Ctx<'_>, fatal: bool, ignore_bom: bool) -> rquickjs::Result<Function<'_>> {
    let mut decoder = if ignore_bom {
        encoding_rs::UTF_8.new_decoder_without_bom_handling()
    } else {
        encoding_rs::UTF_8.new_decoder_with_bom_removal()
    };
    Function::new(
        ctx,
        MutFn::from(move |ctx: Ctx, input: TypedArray<u8>, last: bool| {
            // No await or JS calls can detach the buffer during decoding.
            let data = unsafe { input.as_bytes() }
                .ok_or_else(|| Exception::throw_type(&ctx, "Detached buffer"))?;
            let mut text =
                String::with_capacity(decoder.max_utf8_buffer_length(data.len()).unwrap());
            let (_, _, errors) = decoder.decode_to_string(data, &mut text, last);
            if fatal && errors {
                return Err(Exception::throw_type(&ctx, "Invalid UTF-8"));
            }
            Ok(text)
        }),
    )
}
