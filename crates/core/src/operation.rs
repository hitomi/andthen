//! A catalog entry describes inputs, results and required capabilities.
//! Matching never opens an asset or a device. The application rechecks the
//! selected definition and the same facts when freezing an invocation.
use crate::content::{Kind, Permission, Representation as Rep, Role};
use crate::{ActionParameter, actions};
use uuid::Uuid;

mod matching;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    SaveNote,
    SaveSelected,
    Copy,
    Paste,
    Export,
    Pin,
    GenerateQr,
    RecognizeText,
    ReadQr,
    EditImage,
    ExtractFrame,
    MergeText,
    ToggleTask,
    FilePaths,
    ConfirmCapture,
    FollowUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OperationId {
    Native(&'static str),
    Builtin(Builtin),
    Script(Uuid),
    Template(Uuid),
}

impl OperationId {
    pub fn key(self) -> String {
        use Builtin::*;
        match self {
            Self::Native(key) => format!("native.{key}"),
            Self::Script(id) => format!("script.{:X}", id.hyphenated()),
            Self::Template(id) => format!("template.{:X}", id.hyphenated()),
            Self::Builtin(builtin) => format!(
                "builtin.{}",
                match builtin {
                    SaveNote => "saveNote",
                    SaveSelected => "saveSelected",
                    Copy => "copy",
                    Paste => "paste",
                    Export => "export",
                    Pin => "pin",
                    GenerateQr => "generateQr",
                    RecognizeText => "recognizeText",
                    ReadQr => "readQr",
                    EditImage => "editImage",
                    ExtractFrame => "extractFrame",
                    MergeText => "mergeText",
                    ToggleTask => "toggleTask",
                    FilePaths => "filePaths",
                    ConfirmCapture => "confirmCapture",
                    FollowUp => "followUp",
                }
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Copy,
    Paste,
    Export,
    Pin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quantity {
    One,
    ZeroOrMore,
    Exactly(usize),
    AtLeast(usize),
}
impl Quantity {
    fn accepts(self, count: usize) -> bool {
        match self {
            Self::One => count == 1,
            Self::ZeroOrMore => true,
            Self::AtLeast(min) => count >= min,
            Self::Exactly(required) => count == required,
        }
    }
}

/// A declared material use is independent of the identity of an operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsePurpose {
    Transform,
    Recognition,
    Script,
    Ai,
    Deliver(Delivery),
    Edit,
    Save,
}
impl UsePurpose {
    /// A pin keeps its own recovery copy and an AI call keeps its own turn.
    /// Their retention grant is required even when the source is temporary.
    pub fn permitted(self, allows: impl Fn(Permission) -> bool) -> bool {
        match self {
            Self::Save | Self::Deliver(Delivery::Export) => allows(Permission::Save),
            Self::Ai => allows(Permission::Model) && allows(Permission::Save),
            Self::Deliver(Delivery::Pin) => allows(Permission::Process) && allows(Permission::Save),
            Self::Deliver(Delivery::Copy | Delivery::Paste) => allows(Permission::Clipboard),
            _ => allows(Permission::Process),
        }
    }
}

/// One call slot. Several slots may consume different representations of
/// the same position. Only the position, never a digest, relates the two.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Use {
    pub position: usize,
    pub role: Role,
    pub representation: Rep,
    pub purpose: UsePurpose,
    pub ocr_revision: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pub uses: Vec<Use>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Requirement {
    WritableNote,
    Library,
    ClipboardWrite,
    Ocr,
    Barcode,
    Video,
    Editor,
    NonBlank,
    NonEmpty,
}

/// Representations in a list are ordered by preference. Distinct signatures
/// have equal priority, so multiple valid mappings require an explicit pick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shape {
    List(Quantity, &'static [Rep]),
    Ordered(&'static [(Role, Rep)]),
    Alternatives(&'static [&'static [(Role, Rep)]]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outputs {
    Content(Kind, Quantity),
    Ordered(&'static [Kind]),
    SavedSelection,
    Delivery(Delivery),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Operation {
    id: OperationId,
    revision: u64,
    enabled: bool,
    shape: Shape,
    outputs: Outputs,
    purpose: UsePurpose,
    requirements: &'static [Requirement],
    byte_limit: Option<usize>,
    parameters: Vec<ActionParameter>,
    template: Option<String>,
}

pub const TEXT: &[Rep] = &[Rep::PlainText, Rep::FilePaths, Rep::OcrText];
pub const IMAGE: &[Rep] = &[Rep::RenderedImage];
const TRANSFER: &[Rep] = &[
    Rep::RichText,
    Rep::PlainText,
    Rep::RenderedImage,
    Rep::Files,
    Rep::FilePaths,
    Rep::OcrText,
    Rep::Video,
];

impl Operation {
    pub fn new(
        id: OperationId,
        revision: u64,
        shape: Shape,
        outputs: Outputs,
        purpose: UsePurpose,
    ) -> Self {
        Self {
            id,
            revision,
            enabled: true,
            shape,
            outputs,
            purpose,
            requirements: &[],
            byte_limit: None,
            parameters: Vec::new(),
            template: None,
        }
    }

    pub fn id(&self) -> OperationId {
        self.id
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn requiring(mut self, conditions: &'static [Requirement]) -> Self {
        self.requirements = conditions;
        self
    }
    pub fn with_limit(mut self, bytes: usize) -> Self {
        self.byte_limit = Some(bytes);
        self
    }
    pub fn with_parameters(mut self, fields: Vec<ActionParameter>) -> Self {
        self.parameters = fields;
        self
    }
    pub fn shape(&self) -> Shape {
        self.shape
    }
    pub fn outputs(&self) -> Outputs {
        self.outputs
    }
    pub fn purpose(&self) -> UsePurpose {
        self.purpose
    }
    pub fn parameters(&self) -> &[ActionParameter] {
        &self.parameters
    }
    pub fn template_body(&self) -> Option<&str> {
        self.template.as_deref()
    }

    pub fn valid(&self) -> bool {
        self.revision != 0
            && match (self.purpose, self.outputs) {
                (UsePurpose::Deliver(op), Outputs::Delivery(expected)) => op == expected,
                (UsePurpose::Deliver(_), _) | (_, Outputs::Delivery(_)) => false,
                (_, Outputs::SavedSelection) => self.purpose == UsePurpose::Save,
                _ => true,
            }
            && match self.id {
                OperationId::Native(key) => {
                    !key.is_empty()
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                }
                OperationId::Script(id) | OperationId::Template(id) => !id.is_nil(),
                OperationId::Builtin(_) => true,
            }
            && ActionParameter::validate(&self.parameters).is_ok()
            && self.template.as_deref().is_none_or(|body| {
                crate::intelligence::template_image_field(body, &self.parameters).is_some()
            })
            && match self.shape {
                Shape::List(quantity, reps) => !quantity.accepts(0) && !reps.is_empty(),
                Shape::Ordered(signature) => !signature.is_empty(),
                Shape::Alternatives(variants) => {
                    !variants.is_empty() && variants.iter().all(|v| !v.is_empty())
                }
            }
    }

    pub fn delivery(delivery: Delivery) -> Self {
        use Builtin::*;
        let (id, count, reps) = match delivery {
            Delivery::Copy => (Copy, Quantity::AtLeast(1), TRANSFER),
            Delivery::Paste => (Paste, Quantity::AtLeast(1), TRANSFER),
            Delivery::Export => (
                Export,
                Quantity::AtLeast(1),
                &[
                    Rep::RichText,
                    Rep::PlainText,
                    Rep::FilePaths,
                    Rep::OcrText,
                    Rep::RenderedImage,
                    Rep::Video,
                ][..],
            ),
            Delivery::Pin => (
                Pin,
                Quantity::One,
                &[
                    Rep::PlainText,
                    Rep::FilePaths,
                    Rep::OcrText,
                    Rep::RenderedImage,
                    Rep::Video,
                ][..],
            ),
        };
        let op = Self::new(
            OperationId::Builtin(id),
            1,
            Shape::List(count, reps),
            Outputs::Delivery(delivery),
            UsePurpose::Deliver(delivery),
        );
        if delivery == Delivery::Copy {
            op.requiring(&[Requirement::NonEmpty])
        } else {
            op
        }
    }

    pub fn text_transform(key: &'static str, revision: u64, outputs: Quantity) -> Option<Self> {
        let op = Self::new(
            OperationId::Native(key),
            revision,
            Shape::List(Quantity::One, TEXT),
            Outputs::Content(Kind::Text, outputs),
            UsePurpose::Transform,
        );
        op.valid().then_some(op)
    }

    pub fn script(id: Uuid, revision: u64, fields: Vec<ActionParameter>) -> Self {
        Self::new(
            OperationId::Script(id),
            revision,
            Shape::List(Quantity::One, TEXT),
            Outputs::Content(Kind::Text, Quantity::One),
            UsePurpose::Script,
        )
        .with_limit(4 * 1024 * 1024)
        .with_parameters(fields)
    }

    pub fn template(
        id: Uuid,
        revision: u64,
        body: &str,
        fields: Vec<ActionParameter>,
        language: Option<&str>,
    ) -> Self {
        let mut op = Self::new(
            OperationId::Template(id),
            revision,
            Shape::List(
                Quantity::AtLeast(1),
                &[
                    Rep::PlainText,
                    Rep::FilePaths,
                    Rep::RenderedImage,
                    Rep::OcrText,
                ],
            ),
            Outputs::Content(Kind::Text, Quantity::One),
            UsePurpose::Ai,
        )
        .with_parameters(actions::inputs(body, fields, language));
        op.template = Some(body.to_owned());
        op
    }

    /// Checked against the bound materials before freezing any content.
    /// Delivery tickets never produce content, even an empty result set.
    pub fn accepts_content(
        &self,
        input: &crate::content::Selection,
        mut kinds: impl ExactSizeIterator<Item = Kind>,
    ) -> bool {
        match self.outputs {
            Outputs::Ordered(expected) => kinds.eq(expected.iter().copied()),
            Outputs::Content(kind, quantity) => {
                quantity.accepts(kinds.len()) && kinds.all(|item| item == kind)
            }
            Outputs::SavedSelection => kinds.eq(input.items().iter().map(|item| item.kind())),
            Outputs::Delivery(_) => false,
        }
    }
}

/// Facts supplied by the caller, never discovered by the matcher.
/// None means no model is selected. Some(0) is a text-only model.
#[derive(Clone, Copy, Debug, Default)]
pub struct Capabilities {
    pub library: bool,
    pub clipboard_read: bool,
    pub clipboard_write: bool,
    pub plain_text_only: bool,
    pub paste_target: bool,
    pub export_target: bool,
    pub pin: bool,
    pub ocr: bool,
    pub barcode: bool,
    pub video: bool,
    pub editor: bool,
    pub scripts: bool,
    pub ai: bool,
    pub ai_model: Option<Uuid>,
    pub automatic: bool,
    pub max_images: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub id: OperationId,
    pub revision: u64,
    pub status: Status,
    pub plans: Vec<Plan>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Parameters(Vec<String>),
    Unavailable(Reason),
    Forbidden(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Disabled,
    Stale,
    InvalidDefinition,
    InvalidParameters,
    Quantity,
    Role,
    Representation,
    Fragment,
    ReadOnly,
    Empty,
    TooLarge,
    UnknownSize,
    Offline,
    Missing,
    Replaced,
    Unreadable,
    ExplicitInvocation,
    Library,
    ClipboardRead,
    ClipboardWrite,
    PasteTarget,
    ExportTarget,
    Pin,
    Ocr,
    Barcode,
    Video,
    Scripts,
    Ai,
    Model,
    ImageLimit,
    TemplateInput,
}
