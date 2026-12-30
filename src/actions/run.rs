use super::*;
use crate::ocr;
use andthen_javascript::{Call, Getter};
use anyhow::Context;
use base64::{Engine, engine::general_purpose::STANDARD};
use minijinja::{
    Environment, context,
    value::{Object, ObjectRepr, Serde, Value as JinjaValue, merge_maps},
};
use std::{
    collections::HashSet,
    fmt,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

fn public(vars: &Variables) -> Value {
    Value::Object(
        vars.iter()
            .filter(|(_, v)| !v.secret)
            .map(|(key, v)| (key.clone(), Value::String(v.value.clone())))
            .collect(),
    )
}

fn resolve(defs: &Definitions, values: &Values, vars: &Variables) -> Result<Values> {
    defs.iter()
        .map(|(key, field)| {
            let raw = values.get(key).unwrap_or(&field.default);
            let value = if let Some(name) = raw.get("ref").and_then(Value::as_str) {
                let var = vars
                    .get(name)
                    .with_context(|| format!("Unknown variable: {name}"))?;
                ensure!(
                    (!var.secret || field.kind == FieldType::Secret) && raw == &var.binding(name),
                    "Bind variable again: {name}"
                );
                ensure!(
                    !var.secret || !var.value.is_empty(),
                    "Missing secret: {name}"
                );
                Value::String(var.value.clone())
            } else {
                raw.clone()
            };
            let value = match field.kind {
                FieldType::Number if !value.is_number() => {
                    let s = value.as_str().unwrap_or_default().trim();
                    if s.is_empty() {
                        Value::Null
                    } else {
                        Value::Number(
                            s.parse()
                                .with_context(|| format!("Expected a number: {key}"))?,
                        )
                    }
                }
                FieldType::Switch if !value.is_boolean() => Value::Bool(
                    value
                        .as_str()
                        .unwrap_or("false")
                        .parse()
                        .with_context(|| format!("Expected true or false: {key}"))?,
                ),
                _ if value.is_null() => Value::String(String::new()),
                _ => value,
            };
            Ok((key.clone(), value))
        })
        .collect()
}

impl Meta {
    fn call(&self, settings: &Values, params: &Values, vars: &Variables) -> Result<Call> {
        let mut args = Values::new();
        args.insert(
            "settings".into(),
            resolve(&self.settings, settings, vars)?.into(),
        );
        args.insert("params".into(), resolve(&self.params, params, vars)?.into());
        Ok(Call {
            export: "default".into(),
            args: args.into(),
            globals: public(vars),
            ..Default::default()
        })
    }
}

async fn suggest(source: Arc<str>, export: String, call: Result<Call>) -> Result<Vec<String>> {
    let mut call = call?;
    call.export = export;
    let options = select_biased! {
        result = call.run(&*source, |_| {}).fuse() => result?,
        _ = Timer::after(Duration::from_secs(15)).fuse() => bail!("Loading options timed out"),
    };
    Ok(serde_json::from_value(options)?)
}

/// One selected preset. Keep bindings here, resolve them only for a single request.
pub struct Invocation {
    source: Arc<str>,
    settings: Values,
    saved_params: Option<Arc<Values>>,
    pub meta: Meta,
    pub action: Action,
}

impl Script {
    pub fn suggestions(
        &self,
        export: String,
        settings: &Values,
        params: &Values,
        vars: &Variables,
    ) -> impl Future<Output = Result<Vec<String>>> + use<> {
        suggest(
            self.source.clone(),
            export,
            self.meta.call(settings, params, vars),
        )
    }

    pub fn invocation(&self, index: usize, draft: Option<Action>) -> Arc<Invocation> {
        let saved = self.actions.get(index);
        let action = draft.or_else(|| saved.cloned()).unwrap_or_default();
        Arc::new(Invocation {
            source: self.source.clone(),
            settings: self.settings.clone(),
            // A trial may override parameters. Keep the original preset identity separately.
            saved_params: saved.map(|a| a.params.clone()),
            meta: self.meta.clone(),
            action,
        })
    }
}

/// Prepared once per submission. Only this request holds resolved variables.
pub struct Request {
    invocation: Arc<Invocation>,
    call: Call,
    templates: Environment<'static>,
    pub inputs: Definitions,
}

impl Invocation {
    pub fn uses_secrets(&self) -> bool {
        self.settings
            .values()
            .chain(self.action.params.values())
            .any(|v| v.get("id").is_some())
    }

    pub fn matches(&self, script: &Script) -> bool {
        Arc::ptr_eq(&script.source, &self.source)
            && script.settings == self.settings
            && self.saved_params.as_ref().is_none_or(|params| {
                script
                    .actions
                    .iter()
                    .any(|a| Arc::ptr_eq(&a.params, params))
            })
    }

    pub fn prepare(self: &Arc<Self>, vars: &Variables) -> Result<Request> {
        let call = self.meta.call(&self.settings, &self.action.params, vars)?;
        let mut templates = Environment::new();
        for (key, field) in &self.meta.params {
            if field.kind == FieldType::Template {
                let source = call.args["params"][key]
                    .as_str()
                    .context("Expected a template string")?;
                templates.add_template_owned(key.clone(), source.to_owned())?;
            }
        }
        let mut inputs = self.meta.inputs.clone();
        if inputs.values().any(|f| f.when_referenced) {
            let names: HashSet<_> = templates
                .templates()
                .flat_map(|(_, t)| t.undeclared_variables(true))
                .collect();
            inputs.retain(|key, field| {
                let reserved = matches!(
                    key.as_str(),
                    "text" | "ocr" | "image" | "param" | "global" | "inputs"
                );
                !field.when_referenced
                    || names.contains("inputs")
                    || names.contains(&format!("inputs.{key}"))
                    || (!reserved && names.contains(key))
            });
        }
        Ok(Request {
            invocation: self.clone(),
            call,
            templates,
            inputs,
        })
    }
}

impl Request {
    pub fn suggestions(
        mut self,
        export: String,
        inputs: &Values,
    ) -> impl Future<Output = Result<Vec<String>>> + use<> {
        let call = self.set_inputs(inputs).map(|()| self.call);
        suggest(self.invocation.source.clone(), export, call)
    }

    fn set_inputs(&mut self, inputs: &Values) -> Result<()> {
        self.call.args["inputs"] = resolve(&self.inputs, inputs, &Variables::new())?.into();
        Ok(())
    }

    pub async fn run(
        mut self,
        input: &Input,
        inputs: &Values,
        backend: ocr::Backend,
        output: async_channel::Sender<String>,
    ) -> Result<Value> {
        let is_image = matches!(input, Input::Image { .. });
        ensure!(
            accepts(&self.invocation.meta.accepts, is_image),
            "Unsupported input type"
        );
        self.set_inputs(inputs)?;
        let mut call = self.call;
        let original = input.provide(&mut call, backend);
        if self.templates.templates().next().is_some() {
            let inputs = JinjaValue::from(Serde(&call.args["inputs"]));
            let base = merge_maps([
                inputs.clone(),
                original,
                context! {
                    param => Serde(&call.args["params"]), global => Serde(&call.globals), inputs
                },
            ]);
            for (key, template) in self.templates.templates() {
                call.args["params"][key] = if self.invocation.meta.params[key].with_image {
                    let flag = Arc::new(ImageFlag::default());
                    let image = if is_image {
                        JinjaValue::from_dyn_object(flag.clone())
                    } else {
                        JinjaValue::from("")
                    };
                    let text = template.render(context! {image, ..base.clone()})?;
                    json!({"text":text, "image":flag.0.load(Ordering::Relaxed)})
                } else {
                    Value::String(template.render(base.clone())?)
                };
            }
        }
        // Rendering a template can block on OCR while the user stops the run.
        if output.is_closed() {
            return Ok(Value::Null);
        }
        call.run(&*self.invocation.source, move |text| {
            let _ = output.send_blocking(text);
        })
        .await
    }
}

// Rendering {{ image }} selects the original image without inserting a magic
// string into the text. Merely testing {% if image %} does not attach anything.
#[derive(Debug, Default)]
struct ImageFlag(AtomicBool);

impl Object for ImageFlag {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    fn render(self: &Arc<Self>, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.store(true, Ordering::Relaxed);
        Ok(())
    }
}

impl Input {
    // Both the template and JavaScript can ask for text. Recognize once, only
    // when one of them reads it. Enumerating the image must not trigger OCR.
    fn provide(&self, call: &mut Call, backend: ocr::Backend) -> JinjaValue {
        let (bytes, mime) = match self {
            Self::Text(text) => {
                call.args["input"] = json!({"type":"text","text":text.as_ref()});
                let text = JinjaValue::from(text);
                return context! { text => text.clone(), ocr => text };
            }
            Self::Image { bytes, mime } => (bytes, *mime),
        };
        call.args["input"] = json!({"type":"image"});
        let original = bytes.clone();
        call.getters.push(Getter {
            object: "input",
            key: "image",
            enumerable: true,
            read: Box::new(move || Ok(json!({"mime":mime,"data":STANDARD.encode(&*original)}))),
        });
        let bytes = bytes.clone();
        let ocr = Arc::new(LazyLock::new(move || -> Result<String> {
            let image = image_processing::from_bytes(&bytes)?.into_rgba8();
            Ok(backend.recognize(&image)?.text())
        }));
        let read = ocr.clone();
        call.getters.push(Getter {
            object: "input",
            key: "text",
            enumerable: false,
            read: Box::new(move || match LazyLock::force(&read) {
                Ok(text) => Ok(Value::String(text.clone())),
                Err(e) => anyhow::bail!("{e}"),
            }),
        });
        let lazy = JinjaValue::make_object_map(
            ocr,
            |_| Box::new(std::iter::once(JinjaValue::from("ocr"))),
            |ocr, key| {
                (key.as_str()? == "ocr").then(|| match LazyLock::force(ocr) {
                    Ok(text) => JinjaValue::from(text.as_str()),
                    Err(e) => {
                        minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, e.to_string())
                            .into()
                    }
                })
            },
        );
        context! { text => "", ..lazy }
    }
}
