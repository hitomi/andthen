//! Registration owns the shape, permissions, presentation and implementation.
//! The dispatcher never matches the names of these operations.
use super::*;
use Quantity::{AtLeast, One, ZeroOrMore};
use Representation as Rep;
use access::Purpose;
use andthen_core::ParameterKind;

const COUNT: usize = 4096;
const BYTES: usize = 16 * 1024 * 1024;

fn split<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Vec<String>, Error> {
    let mut items = Vec::new();
    for line in lines {
        if items.len() == COUNT {
            return Err(Error::OutputLimit(COUNT));
        }
        items.push(line.to_owned());
    }
    Ok(items)
}

fn join<'a>(texts: impl Iterator<Item = &'a str>, separator: &str) -> Result<String, Error> {
    let mut merged = String::new();
    for (i, value) in texts.enumerate() {
        let delimiter = if i == 0 { "" } else { separator };
        if value.len().saturating_add(delimiter.len()) > BYTES - merged.len() {
            return Err(Error::Rejected(Status::Forbidden(Reason::TooLarge)));
        }
        merged.push_str(delimiter);
        merged.push_str(value);
    }
    Ok(merged)
}

fn field(id: u128, key: &str, label: &str) -> ActionParameter {
    ActionParameter {
        id: Uuid::from_u128(id),
        key: key.into(),
        label: label.into(),
        kind: ParameterKind::Text,
        options: Vec::new(),
        default_value: String::new(),
        default_source: None,
    }
}

fn argument(arguments: &Arguments) -> Result<String, Error> {
    match arguments.values().next() {
        Some(script::Argument::Text(value)) if arguments.len() == 1 && !value.is_empty() => {
            Ok(value.clone())
        }
        _ => Err(Error::Invalid),
    }
}

fn texts(items: &[Operand<'_>]) -> Result<Vec<String>, Error> {
    items
        .iter()
        .map(|item| match item {
            Operand::Text(value) => Ok((*value).to_owned()),
            _ => Err(Error::Invalid),
        })
        .collect()
}

fn products(values: Vec<String>) -> Result<Vec<Product>, Error> {
    Ok(values
        .into_iter()
        .map(|s| Product::Text(s.into()))
        .collect())
}

fn text_definitions() -> Result<Vec<Definition>, Error> {
    let clean = Definition::transform(
        "removeEmptyLines",
        1,
        ("去除空行", "Remove blank lines"),
        One,
        |text| {
            Ok(vec![join(
                text.lines().filter(|line| !line.trim().is_empty()),
                "\n",
            )?])
        },
    )?;
    let lines = Definition::transform(
        "splitLines",
        1,
        ("按行拆分", "Split into lines"),
        ZeroOrMore,
        |text| split(text.lines()),
    )?;
    let split_by = Definition::processor(
        Operation::new(
            OperationId::Native("splitBy"),
            1,
            Shape::List(One, TEXT),
            Outputs::Content(Kind::Text, ZeroOrMore),
            UsePurpose::Transform,
        )
        .with_parameters(vec![field(1, "delimiter", "分隔符")])
        .with_limit(BYTES),
        ("按分隔符拆分", "Split by delimiter"),
        |items, args, _| {
            let [Operand::Text(text)] = items else {
                return Err(Error::Invalid);
            };
            products(split(text.split(&argument(args)?))?)
        },
    )?;
    let join_with = Definition::processor(
        Operation::new(
            OperationId::Native("joinWith"),
            1,
            Shape::List(AtLeast(2), TEXT),
            Outputs::Content(Kind::Text, One),
            UsePurpose::Transform,
        )
        .with_parameters(vec![field(2, "separator", "连接符")])
        .with_limit(BYTES),
        ("按指定连接符拼接", "Join with separator"),
        |items, args, _| {
            products(vec![join(
                texts(items)?.iter().map(String::as_str),
                &argument(args)?,
            )?])
        },
    )?;
    Ok(vec![clean, lines, split_by, join_with])
}

fn definition(
    operation: Operation,
    label: (&str, &'static str),
    implementation: Implementation,
    publication: Purpose,
) -> Definition {
    Definition {
        operation,
        name: label.0.to_owned(),
        english: Some(label.1),
        implementation,
        publication,
    }
}

fn builtin(id: Builtin, inputs: Shape, outputs: Outputs, usage: UsePurpose) -> Operation {
    Operation::new(OperationId::Builtin(id), 1, inputs, outputs, usage)
}

pub(super) fn definitions() -> Vec<Definition> {
    use Implementation::{Interactive, Native};
    use Kind::{Image, Text};
    use Outputs::Content;
    use Requirement::{Barcode, NonBlank, Ocr, Video};
    use Shape::List;
    use UsePurpose::{Edit, Recognition, Save, Transform};
    let mut entries = Vec::new();
    for (delivery, label) in [
        (Delivery::Copy, ("复制", "Copy")),
        (Delivery::Paste, ("粘贴", "Paste")),
        (Delivery::Export, ("导出到文件夹…", "Export to folder…")),
        (Delivery::Pin, ("贴出", "Pin")),
    ] {
        entries.push(definition(
            Operation::delivery(delivery),
            label,
            Implementation::Delivery(delivery),
            Purpose::Derived,
        ));
    }
    entries.push(definition(
        Operation::new(
            OperationId::Native("askImages"),
            1,
            List(AtLeast(1), IMAGE),
            Content(Text, One),
            UsePurpose::Ai,
        ),
        ("多图提问", "Ask about images"),
        Interactive(Tasks::start_ai),
        Purpose::Ai,
    ));
    for (operation, label, start) in [
        (
            builtin(
                Builtin::GenerateQr,
                List(One, TEXT),
                Content(Image, One),
                Edit,
            )
            .with_limit(crate::qr::BYTE_LIMIT)
            .with_parameters(vec![ActionParameter {
                kind: ParameterKind::Choice,
                options: crate::qr::SIZES.iter().map(usize::to_string).collect(),
                default_value: "512".into(),
                ..field(3, "size", "尺寸 / Size")
            }])
            .requiring(&[NonBlank]),
            ("生成二维码", "Generate QR code"),
            Tasks::generate_qr as Start,
        ),
        (
            builtin(
                Builtin::RecognizeText,
                List(One, IMAGE),
                Content(Text, ZeroOrMore),
                Recognition,
            )
            .requiring(&[Ocr]),
            ("识别文字", "Recognize text"),
            Tasks::start_ocr,
        ),
        (
            builtin(
                Builtin::ReadQr,
                List(One, IMAGE),
                Content(Text, ZeroOrMore),
                Recognition,
            )
            .requiring(&[Barcode]),
            ("识别二维码", "Read QR codes"),
            Tasks::start_codes,
        ),
        (
            builtin(
                Builtin::EditImage,
                List(One, IMAGE),
                Content(Image, One),
                Edit,
            )
            .requiring(&[Requirement::Editor]),
            ("编辑图片", "Edit image"),
            Tasks::start_edit,
        ),
        (
            builtin(
                Builtin::ExtractFrame,
                List(One, &[Rep::Video]),
                Content(Image, One),
                Edit,
            )
            .requiring(&[Video])
            .with_parameters(vec![ActionParameter {
                default_value: "0".into(),
                ..field(4, "seconds", "时间（秒） / Seconds")
            }]),
            ("提取视频帧", "Extract frame"),
            Tasks::extract_frame,
        ),
    ] {
        entries.push(definition(
            operation,
            label,
            Interactive(start),
            Purpose::Derived,
        ));
    }
    entries.push(definition(
        builtin(Builtin::SaveNote, List(One, TEXT), Content(Text, One), Save),
        ("存为笔记", "Save as note"),
        Implementation::Save,
        Purpose::SaveNote,
    ));
    entries.push(definition(
        builtin(
            Builtin::SaveSelected,
            List(
                AtLeast(1),
                &[Rep::PlainText, Rep::RenderedImage, Rep::Files, Rep::Video],
            ),
            Outputs::SavedSelection,
            Save,
        ),
        ("按原类型保存所选内容", "Save selected content"),
        Implementation::Save,
        Purpose::SaveSelected,
    ));
    entries.push(definition(
        builtin(
            Builtin::MergeText,
            List(AtLeast(2), TEXT),
            Content(Text, One),
            Transform,
        )
        .with_limit(BYTES),
        ("合并文字", "Merge text"),
        Native(Arc::new(|items, _, _| {
            let values = texts(items)?;
            Ok(vec![Product::Text(
                join(values.iter().map(String::as_str), "\n")?.into(),
            )])
        })),
        Purpose::Derived,
    ));
    entries.push(definition(
        builtin(
            Builtin::FilePaths,
            List(One, &[Rep::Files]),
            Content(Text, One),
            Transform,
        ),
        ("取路径文字", "Get file paths"),
        Native(Arc::new(|items, _, _| {
            let [Operand::Files(files)] = items else {
                return Err(Error::Invalid);
            };
            let paths = files
                .iter()
                .map(|file| file.path.to_str().ok_or(Error::Invalid))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(vec![Product::Text(join(paths.into_iter(), "\n")?.into())])
        })),
        Purpose::Derived,
    ));
    entries.extend(text_definitions().expect("valid text definitions"));
    entries
}
