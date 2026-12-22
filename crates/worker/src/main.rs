//! Run one explicitly requested text transformation, then exit. No application
//! lifecycle, filesystem bindings, JS module loader, network, or persistent VM.
mod limits;

use rquickjs::{Coerced, Context, Ctx, Error, FromJs, Function, Object, Runtime, Value};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    process::ExitCode,
    time::Instant,
};

const PRELUDE: &str = include_str!("../prelude.js");

#[derive(Deserialize)]
#[serde(untagged)]
enum Argument {
    Text(String),
    Toggle(bool),
}

#[derive(Deserialize)]
struct ScriptJob {
    code: String,
    text: String,
    #[serde(default)]
    arguments: BTreeMap<String, Argument>,
}

impl ScriptJob {
    fn input_size(&self) -> usize {
        self.arguments
            .iter()
            .fold(self.text.len(), |total, (key, value)| {
                total
                    + key.len()
                    + match value {
                        Argument::Text(value) => value.len(),
                        Argument::Toggle(_) => 1,
                    }
            })
    }

    fn call<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        // A script may declare its own local `params`. Preserve both the
        // single formal parameter and arguments.length when none were supplied.
        let signature = if self.arguments.is_empty() {
            "input"
        } else {
            "input, params"
        };
        let function: Function = ctx.eval(format!(
            "(function({signature}){{'use strict';\n{}\n}})",
            self.code
        ))?;
        if self.arguments.is_empty() {
            return function.call((&self.text,));
        }
        let params = Object::new(ctx.clone())?;
        for (key, value) in &self.arguments {
            match value {
                Argument::Text(value) => params.set(key.as_str(), value.as_str())?,
                Argument::Toggle(value) => params.set(key.as_str(), *value)?,
            }
        }
        function.call((&self.text, params))
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reply {
    Text { text: String },
    Error { error: String },
}

fn english() -> bool {
    std::env::var("LANG").is_ok_and(|s| s.starts_with("en"))
}

fn message(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

fn exception(ctx: &Ctx<'_>, error: Error) -> String {
    if matches!(error, Error::Allocation) {
        return message(
            "脚本超出内存限制。",
            "The script exceeded its memory limit.",
        )
        .into();
    }
    let unreadable = message(
        "脚本异常，无法读取错误信息。",
        "Couldn’t read the script error.",
    );
    if !error.is_exception() {
        return unreadable.into();
    }
    let Ok(Coerced(value)) = Coerced::<rquickjs::String>::from_js(ctx, ctx.catch()) else {
        return unreadable.into();
    };
    let Ok(raw) = value.to_cstring() else {
        return unreadable.into();
    };
    if raw.is_empty() {
        return message("脚本抛出了空异常。", "The script threw an empty exception.").into();
    }
    // Only convert the prefix that can contribute to 720 UTF-16 units.
    let bytes = &raw.as_bytes()[..raw.len().min(720 * 3 + 4)];
    let text = String::from_utf8_lossy(bytes);
    if text == "InternalError: out of memory" {
        return message(
            "脚本超出内存限制。",
            "The script exceeded its memory limit.",
        )
        .into();
    }
    let mut units = text.encode_utf16();
    let prefix: Vec<_> = units.by_ref().take(720).collect();
    let suffix = if units.next().is_some() { "…" } else { "" };
    format!(
        "{}{}{suffix}",
        message("脚本异常 · ", "Script error · "),
        String::from_utf16_lossy(&prefix)
    )
}

fn execute(job: ScriptJob) -> Result<String, String> {
    if job.code.len() > limits::CODE || job.input_size() > limits::TEXT {
        return Err(message("输入或脚本过长。", "The input or script is too long.").into());
    }
    let unavailable = message("无法启动 QuickJS。", "Can’t start QuickJS.");
    let runtime = Runtime::new().map_err(|_| unavailable)?;
    runtime.set_memory_limit(limits::HEAP);
    runtime.set_max_stack_size(limits::STACK);
    let start = Instant::now();
    runtime.set_interrupt_handler(Some(Box::new(move || start.elapsed() >= limits::TIME)));
    let context = Context::full(&runtime).map_err(|_| unavailable)?;
    context.with(|ctx| {
        let installer: Function = ctx.eval(PRELUDE).map_err(|_| unavailable)?;
        installer
            .call::<_, ()>((english(),))
            .map_err(|_| unavailable)?;
        let result = job.call(&ctx);
        if start.elapsed() >= limits::TIME {
            return Err(message(
                "脚本超时，已终止运行。",
                "Script timed out and was stopped.",
            )
            .into());
        }
        let value = result.map_err(|e| exception(&ctx, e))?;
        let Some(string) = value.into_string() else {
            return Err(message(
                "脚本应通过 return 返回一段文字。",
                "Use return to return a string from the script.",
            )
            .into());
        };
        // QuickJS can represent unpaired UTF-16 surrogates as WTF-8. Reject
        // them instead of replacing them before another script sees the result.
        let raw = string
            .to_cstring()
            .map_err(|_| message("无法读取脚本结果。", "Can’t read the script result."))?;
        if raw.len() > limits::TEXT {
            return Err(message("脚本输出超过 4 MiB。", "Script output exceeds 4 MiB.").into());
        }
        let text = raw.validate().map_err(|_| {
            message(
                "脚本结果不是有效的 Unicode 文字。",
                "The script returned invalid Unicode.",
            )
        })?;
        Ok(text.as_str().to_owned())
    })
}

fn run() -> io::Result<()> {
    limits::monitor();
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(limits::WIRE as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limits::WIRE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let job: ScriptJob = serde_json::from_slice(&bytes)?;
    drop(bytes);
    let reply = match execute(job) {
        Ok(text) => Reply::Text { text },
        Err(error) => Reply::Error { error },
    };
    // A 4 MiB result takes at most 24 MiB as JSON (escaped control characters).
    let mut out = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut out, &reply)?;
    out.flush()
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() != Some("--andthen-script-worker".as_ref())
        || run().is_err()
    {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
