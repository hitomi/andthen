//! Encode the exact conversation and image slices committed to history.
pub mod transport;

use base64::{display::Base64Display, engine::general_purpose::STANDARD};
use serde::{Serialize, Serializer};
use std::{borrow::Cow, ffi::CStr};

fn mime(bytes: &[u8]) -> Option<&'static CStr> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(c"image/png"),
        [0xff, 0xd8, ..] => Some(c"image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some(c"image/gif"),
        _ if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => Some(c"image/webp"),
        _ => None,
    }
}

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
enum Message<'a> {
    User { content: Content<'a> },
    Assistant { content: &'a str },
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Text(Cow<'a, str>),
    Parts(Vec<Part<'a>>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    Text { text: &'a str },
    ImageUrl { image_url: ImageUrl<'a> },
}

#[derive(Serialize)]
struct ImageUrl<'a> {
    url: DataUrl<'a>,
}

struct DataUrl<'a> {
    mime: &'static str,
    bytes: &'a [u8],
}

impl Serialize for DataUrl<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // serde_json writes Display chunks directly to the destination, avoiding
        // separate full-size Base64 and data: URL allocations for each image.
        serializer.collect_str(&format_args!(
            "data:{};base64,{}",
            self.mime,
            Base64Display::new(self.bytes, &STANDARD)
        ))
    }
}

pub struct Exchange<'a> {
    pub before: &'a str,
    pub after: &'a str,
    pub answer: &'a str,
    pub image_count: usize,
}

pub fn encode(
    model: &str,
    direct: bool,
    turns: &[Exchange<'_>],
    mut images: &[&[u8]],
) -> Option<Vec<u8>> {
    let (_, history) = turns.split_last()?;
    let mut messages = Vec::with_capacity(history.len() * 2 + 1);
    let mut capacity = 128usize.checked_add(model.len())?;
    for (index, turn) in turns.iter().enumerate() {
        let before = turn.before;
        let after = turn.after;
        // Account for JSON framing as well as attachments. Reserving just
        // the Base64 length would grow the buffer again on the last part.
        capacity = capacity
            .checked_add(96)?
            .checked_add(before.len())?
            .checked_add(after.len())?
            .checked_add(turn.answer.len())?;
        let content = if turn.image_count == 0 {
            Content::Text(if after.is_empty() {
                Cow::Borrowed(before)
            } else {
                Cow::Owned(format!("{before}{after}"))
            })
        } else {
            let (attachments, remaining) = images.split_at_checked(turn.image_count)?;
            images = remaining;
            let mut parts = Vec::with_capacity(attachments.len() + 2);
            if !before.is_empty() {
                parts.push(Part::Text { text: before });
            }
            for &bytes in attachments {
                let mime = mime(bytes)?.to_str().ok()?;
                capacity = capacity
                    .checked_add(72)?
                    .checked_add(base64::encoded_len(bytes.len(), true)?)?;
                parts.push(Part::ImageUrl {
                    image_url: ImageUrl {
                        url: DataUrl { mime, bytes },
                    },
                });
            }
            if !after.is_empty() {
                parts.push(Part::Text { text: after });
            }
            Content::Parts(parts)
        };
        messages.push(Message::User { content });
        if index < history.len() {
            messages.push(Message::Assistant {
                content: turn.answer,
            });
        }
    }
    if !images.is_empty() {
        return None;
    }
    let request = Body {
        model,
        messages,
        stream: true,
        reasoning_effort: direct.then_some("none"),
    };
    let mut output = Vec::new();
    output.try_reserve_exact(capacity).ok()?;
    serde_json::to_writer(&mut output, &request).ok()?;
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn ordered_attachments_and_text_use_chat_completions_shape() {
        let history = Exchange {
            before: "前",
            after: "后",
            answer: "line\n\"quoted\"",
            image_count: 2,
        };
        let question = Exchange {
            before: "foo\0",
            after: "bar",
            answer: "",
            image_count: 0,
        };
        let images = [b"GIF8".as_slice(), b"\xff\xd8"];
        let encoded = encode("m", true, &[history, question], &images).unwrap();
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            value,
            json!({
                "model": "m", "stream": true, "reasoning_effort": "none",
                "messages": [
                    {"role": "user", "content": [
                        {"type": "text", "text": "前"},
                        {"type": "image_url", "image_url": {"url":"data:image/gif;base64,R0lGOA=="}},
                        {"type": "image_url", "image_url": {"url":"data:image/jpeg;base64,/9g="}},
                        {"type": "text", "text": "后"}
                    ]},
                    {"role": "assistant", "content": "line\n\"quoted\""},
                    {"role": "user", "content": "foo\0bar"}
                ]
            })
        );
    }

    #[test]
    fn image_only_prompts_reject_misaligned_or_unknown_bytes() {
        let turns = [Exchange {
            before: "",
            after: "",
            answer: "",
            image_count: 1,
        }];
        let image = b"RIFF1234WEBP";
        assert!(encode("m", false, &turns, &[]).is_none());
        assert!(encode("m", false, &turns, &[image, image]).is_none());
        assert!(encode("m", false, &turns, &[b"RIFF1234WAVE"]).is_none());
        let encoded = encode("m", false, &turns, &[image]).unwrap();
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        assert!(value.get("reasoning_effort").is_none());
        let parts = value["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 1);
        assert!(
            parts[0]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/webp;base64,")
        );
    }
}
