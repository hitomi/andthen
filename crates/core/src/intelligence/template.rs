//! One execution path for matching, preview and submission. Template code
//! only sees the presence of source fields. The formatter handles their values.
mod syntax;
#[cfg(test)]
mod tests;

use crate::ActionParameter;
use minijinja::{
    Environment, Error, ErrorKind, UndefinedBehavior, Value, context, escape_formatter,
    value::{Object, ObjectRepr},
};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type Diagnostic = (&'static str, String);
type Values = HashMap<String, String>;
type Inputs = (bool, usize, bool);
// Allow two full 4 MiB text inputs. The model's context is checked separately.
const PROMPT_BYTES: usize = 8 * 1024 * 1024;
const FIELDS: &[&str] = &[
    "text",
    "image",
    "ocr",
    "input",
    "clipboard",
    "app",
    "url",
    "language",
];

#[derive(Debug, Default)]
pub struct Expansion {
    pub before: String,
    pub after: String,
    pub images: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TemplateUsage(HashSet<&'static str>);

impl TemplateUsage {
    pub fn contains(&self, key: &str) -> bool {
        self.0.contains(key)
    }

    pub fn text_tool(&self) -> bool {
        self.contains("text") && self.0.iter().all(|k| matches!(*k, "text" | "language"))
    }

    /// A draft with no source can ask for an image later. Multiple images
    /// are an ordered group, and OCR only refers to a single image.
    pub fn allowed(&self, text: bool, image_count: usize, ocr: Option<bool>) -> bool {
        let image = self.contains("image");
        let reads_ocr = self.contains("ocr");
        if reads_ocr && ocr != Some(true) {
            return false;
        }
        match image_count {
            0 => !image || (!text && ocr.is_none()),
            1 => true,
            _ if image => !reads_ocr,
            _ => text && self.contains("text") && !reads_ocr,
        }
    }
}

#[derive(Debug)]
struct Field {
    name: &'static str,
    present: bool,
}

impl Object for Field {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }
    fn is_true(self: &Arc<Self>) -> bool {
        self.present
    }
}

/// MiniJinja writes literal segments directly to the writer. Switch that
/// writer at the image expression, without placing a sentinel in user text.
#[derive(Default)]
struct Writer {
    after_image: Arc<AtomicBool>,
    output: Expansion,
}

impl io::Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > PROMPT_BYTES - self.output.before.len() - self.output.after.len() {
            return Err(io::Error::other("prompt too large"));
        }
        let target = if self.after_image.load(Ordering::Relaxed) {
            &mut self.output.after
        } else {
            &mut self.output.before
        };
        target.push_str(std::str::from_utf8(bytes).map_err(io::Error::other)?);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn present(values: &Values, key: &str) -> bool {
    values
        .get(key)
        .is_some_and(|s| !s.trim_matches(crate::whitespace).is_empty())
}

fn execute(
    body: &str,
    fields: &[ActionParameter],
    (text, images, ocr): Inputs,
    arguments: &Values,
    values: Option<Values>,
) -> Result<(TemplateUsage, Expansion), Diagnostic> {
    let preview_usage = values.is_none();
    let mut writer = Writer::default();
    let after_image = Arc::clone(&writer.after_image);
    let mut env = Environment::empty();
    env.set_syntax(syntax::config());
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_fuel(Some(1_000_000));
    env.set_formatter(move |out, state, value| {
        let Some(field) = value.downcast_object_ref::<Field>() else {
            return escape_formatter(out, state, value);
        };
        state
            .get_or_insert_extension(TemplateUsage::default())
            .0
            .insert(field.name);
        if field.name == "image" {
            if after_image.swap(true, Ordering::Relaxed) {
                return Err(Error::new(ErrorKind::InvalidOperation, "images"));
            }
        } else if let Some(values) = &values {
            if !present(values, field.name) {
                return Err(Error::new(ErrorKind::InvalidOperation, field.name));
            }
            out.write_str(&values[field.name])?;
        }
        Ok(())
    });
    let param = Value::from_pairs(fields.iter().filter_map(|field| {
        let value = arguments
            .get(&field.key)
            .or_else(|| preview_usage.then_some(&field.default_value))?;
        Some((field.key.as_str(), value.as_str()))
    }));
    let field = |name, present| Value::from_object(Field { name, present });
    let context = context! {
        text => field("text", text), image => field("image", images != 0), ocr => field("ocr", ocr),
        input => field("input", false), clipboard => field("clipboard", false),
        app => field("app", false), url => field("url", false), language => field("language", false),
        param
    };
    let template = env
        .template_from_str(body)
        .map_err(|_| ("braces", String::new()))?;
    let rendered = template
        .render_captured_to(context, &mut writer)
        .map_err(|e| match (e.kind(), e.detail()) {
            (ErrorKind::InvalidOperation, Some("images")) => ("images", String::new()),
            (ErrorKind::InvalidOperation, Some(key)) if FIELDS.contains(&key) => {
                ("missing", key.into())
            }
            (ErrorKind::UndefinedError, _) => ("parameter", String::new()),
            _ => ("invalid", String::new()),
        })?;
    let usage = rendered
        .state()
        .get_extension::<TemplateUsage>()
        .cloned()
        .unwrap_or_default();
    writer.output.images = usage.contains("image");
    Ok((usage, writer.output))
}

pub(crate) fn template_image_field(body: &str, fields: &[ActionParameter]) -> Option<bool> {
    syntax::validate(body, Some(fields))
        .ok()
        .map(|def| def.requires_image)
}

pub(crate) fn template_variables(body: &str) -> HashSet<String> {
    syntax::validate(body, None)
        .map(|def| def.references)
        .unwrap_or_default()
}

/// All references, including conditions and branches that are not taken.
/// Do not use this for permission to read or transmit data.
pub fn template_references(body: &str, key: &str) -> bool {
    template_variables(body).contains(key)
}

/// Output fields on the chosen path. Inputs that are missing can still be
/// requested, allowing callers to resolve them before final expansion.
pub fn template_usage(
    body: &str,
    fields: &[ActionParameter],
    text: bool,
    image_count: usize,
    ocr: bool,
    arguments: &Values,
) -> Result<TemplateUsage, Diagnostic> {
    syntax::validate(body, Some(fields))?;
    execute(body, fields, (text, image_count, ocr), arguments, None).map(|(usage, _)| usage)
}

pub fn template_allowed(
    body: &str,
    fields: &[ActionParameter],
    text: bool,
    image_count: usize,
    ocr: Option<bool>,
) -> bool {
    template_usage(
        body,
        fields,
        text,
        image_count,
        ocr == Some(true),
        &Values::new(),
    )
    .is_ok_and(|usage| usage.allowed(text, image_count, ocr))
}

/// A capture can recognize its composite before dispatch. Clipboard
/// images do not offer this extra input.
pub const CAPTURE_MENU: u8 = 4;

/// Clipboard modes use (text | image << 1), plus the capture mode.
pub fn template_menu(body: &str, fields: &[ActionParameter]) -> u8 {
    let Ok(definition) = syntax::validate(body, Some(fields)) else {
        return 0;
    };
    let mut flags = 0;
    for mode in 0..=CAPTURE_MENU {
        let capture = mode == CAPTURE_MENU;
        let text = mode & 1 != 0;
        let count = if capture { 1 } else { usize::from(mode >> 1) };
        if let Ok((usage, _)) = execute(body, fields, (text, count, capture), &Values::new(), None)
            && usage.allowed(text, count, capture.then_some(true))
            && (count == 0
                || usage.contains("ocr")
                || usage.contains("image")
                || (text && usage.contains("text"))
                || (definition.references.contains("text") && !usage.contains("text")))
        {
            flags |= 1 << mode;
        }
    }
    flags
}

pub fn template_tip(body: &str, fields: &[ActionParameter]) -> bool {
    template_usage(body, fields, true, 0, false, &Values::new())
        .is_ok_and(|usage| usage.text_tool())
}

pub fn expand(
    body: &str,
    fields: &[ActionParameter],
    values: Values,
    arguments: Values,
    image_count: usize,
) -> Result<Expansion, Diagnostic> {
    syntax::validate(body, Some(fields))?;
    let inputs = (
        present(&values, "text"),
        image_count,
        present(&values, "ocr"),
    );
    let (_, output) = execute(body, fields, inputs, &arguments, Some(values))?;
    if output.images && image_count == 0 {
        return Err(("missing", "image".into()));
    }
    if !output.images && output.before.trim_matches(crate::whitespace).is_empty() {
        return Err(("empty", String::new()));
    }
    Ok(output)
}

pub fn template_preview(
    body: &str,
    fields: &[ActionParameter],
    values: Values,
    arguments: Values,
    image_label: &str,
) -> Result<String, Diagnostic> {
    let inputs = (
        present(&values, "text"),
        usize::from(!image_label.is_empty()),
        present(&values, "ocr"),
    );
    template_preview_with_inputs(body, fields, values, arguments, image_label, inputs)
}

/// The draft can display placeholders for unresolved values. Those labels
/// must not make an absent input look present to a condition.
pub fn template_preview_with_inputs(
    body: &str,
    fields: &[ActionParameter],
    values: Values,
    arguments: Values,
    image_label: &str,
    inputs: Inputs,
) -> Result<String, Diagnostic> {
    syntax::validate(body, Some(fields))?;
    // An explicit image expression can still display the attachment placeholder.
    let (_, mut result) = execute(body, fields, inputs, &arguments, Some(values))?;
    if result.images {
        if image_label.is_empty() {
            return Err(("missing", "image".into()));
        }
        if image_label.len() > PROMPT_BYTES - result.before.len() - result.after.len() {
            return Err(("invalid", String::new()));
        }
        result.before.push_str(image_label);
        result.before.push_str(&result.after);
    }
    Ok(result.before)
}
