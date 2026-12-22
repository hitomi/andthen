//! Registration owns the shape, permissions, presentation and implementation.
//! The dispatcher never matches the names of these operations.
use super::*;
use Quantity::{AtLeast, One, ZeroOrMore};
use Representation as Rep;
use access::Purpose;
use andthen_core::ParameterKind;

use crate::content::media::transform::TEXT_LIMIT as BYTES;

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

fn text_definitions() -> Result<Vec<Definition>, Error> {
    let clean = Definition::transform(
        "removeEmptyLines",
        1,
        ("去除空行", "Remove blank lines"),
        One,
        |text, cx| {
            Ok(vec![cx.join(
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
        |text, cx| text.lines().map(|s| cx.text(s)).collect(),
    )?;
    let split_by = Definition::parameterized_text(
        "splitBy",
        1,
        ("按分隔符拆分", "Split by delimiter"),
        ZeroOrMore,
        field(1, "delimiter", "分隔符"),
        |text, delimiter, cx| {
            if delimiter.is_empty() {
                return Err(Error::Invalid);
            }
            text.split(delimiter).map(|s| cx.text(s)).collect()
        },
    )?;
    let join_with = Definition::parameterized_text_list(
        "joinWith",
        1,
        ("按指定连接符拼接", "Join with separator"),
        AtLeast(2),
        One,
        field(2, "separator", "连接符"),
        |values, separator, cx| {
            if separator.is_empty() {
                return Err(Error::Invalid);
            }
            Ok(vec![cx.join(values.iter().copied(), separator)?])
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
        Native(Arc::new(|items, _, cx| {
            let values = texts(items)?;
            Ok(vec![cx.join(values.into_iter(), "\n")?])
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
        Native(Arc::new(|items, _, cx| {
            let [
                Input {
                    value: Operand::Files(files),
                    ..
                },
            ] = items
            else {
                return Err(Error::Invalid);
            };
            let paths = files
                .iter()
                .map(|file| file.path.to_str().ok_or(Error::Invalid))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(vec![cx.join(paths.into_iter(), "\n")?])
        })),
        Purpose::Derived,
    ));
    entries.push(
        Definition::processor(
            Operation::new(
                OperationId::Native("grayscale"),
                1,
                List(One, IMAGE),
                Content(Image, One),
                Transform,
            ),
            ("转为灰度", "Grayscale"),
            |items, _, _| {
                let [item] = items else {
                    return Err(Error::Invalid);
                };
                Ok(vec![
                    item.image()?
                        .transform(media::Transform::default().grayscale())?,
                ])
            },
        )
        .expect("valid grayscale definition"),
    );
    entries.extend(text_definitions().expect("valid text definitions"));
    entries
}
