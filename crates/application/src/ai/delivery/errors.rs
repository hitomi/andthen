use super::{
    super::submission::{Decision, Outcome},
    t,
};
use andthen_core::{
    ActionParameter, ParameterIssue,
    intelligence::{conversation::Route, request::PromptPath},
};

pub(super) fn input_changed(en: bool) -> String {
    t(
        en,
        "输入或设置已变更，请重试。",
        "Input or settings changed. Try again.",
    )
    .to_owned()
}

pub(super) fn admission(decision: &Decision, limit: isize, en: bool) -> String {
    use PromptPath::*;
    match decision.path {
        Unsaved=>t(en,"回答尚未写入资料库，请重试保存。","The answer is not saved. Retry saving first."),
        MissingService=>t(en,"请先在设置中添加 AI 服务。","Add an AI service in Settings first."),
        MissingTarget=>t(en,"模型不可用，请重新选择。","Select an available model."),
        StaleTemplate=>t(en,"当前模板已更改或删除，请重新选择。","This template changed. Select it again."),
        UnsupportedImages=>t(en,"当前模板在此条件下无法处理多张图片。请保留一张图片，或调整模板和参数。","This template cannot use multiple images with the current inputs. Keep one image or change the template or parameters."),
        Blank=>t(en,"请输入追问。","Enter a follow-up question."),
        _=>match decision.outcome {
            Outcome::WrongRoute=>match decision.route {
                Route::InvalidTurn=>t(en,"只能重试当前会话中已结束的调用。","Retry a finished request in this conversation."),
                Route::Changed=>t(en,"原服务地址或模型已经更改，无法按旧快照重试。请用原文新建对话。","The endpoint or model has changed. Start a new conversation with the original text."),
                _=>t(en,"原模型已不可用，请重新选择。","The original model is no longer available."),
            },
            Outcome::MissingContext=>t(en,"原调用上下文不完整，无法按快照重试。请使用原文新建对话。","The original context is incomplete. Start a new conversation."),
            Outcome::TooManyImages=>return image_limit(decision.images, limit, en),
            Outcome::TooLong=>t(en,"超过模型设置的上下文长度。请缩短输入、减少上下文或新建对话。","The context is too long. Shorten the input, exclude earlier replies or start a new chat."),
            _=>return input_changed(en),
        }
    }.into()
}

pub(super) fn image_limit(count: isize, limit: isize, en: bool) -> String {
    if limit == 0 {
        return t(
            en,
            "所选模型不支持图片。请选择支持图片的模型，或只发送文字。",
            "This model does not accept images. Choose a model that supports images or send text only.",
        )
        .into();
    }
    if en {
        format!(
            "This request includes {count} images. The model accepts up to {limit}. Adjust the input, context or model."
        )
    } else {
        format!("包含 {count} 张图片，所选模型最多支持 {limit} 张。请调整素材、上下文或模型。")
    }
}

pub(super) fn template(kind: &str, key: &str, en: bool) -> String {
    if kind == "empty" {
        return t(
            en,
            "模板没有生成可发送的内容。请补充输入或设置默认值。",
            "The template produced no content. Add input or set a default value.",
        )
        .into();
    }
    if kind == "missing" {
        if key == "image" {
            return t(en, "请添加图片。", "Add an image.").into();
        }
        if en {
            return format!("Provide a value for {{{{{key}}}}} before sending.");
        }
        let field = match key {
            "text" => "输入文字",
            "input" => "问题",
            "ocr" => "识别文字",
            "clipboard" => "剪贴板文字",
            "app" => "来源应用",
            "url" => "网页地址",
            "language" => "目标语言",
            _ => key,
        };
        return format!("缺少{field}，请补充后再发送。");
    }
    t(
        en,
        "模板或参数无效，请检查后再发送。",
        "Check the template and parameters before sending.",
    )
    .into()
}
pub(super) fn parameter(error: ParameterIssue, fields: &[ActionParameter], en: bool) -> String {
    if let ParameterIssue::Required(i)
    | ParameterIssue::InvalidToggle(i)
    | ParameterIssue::InvalidChoice(i) = error
        && let Some(field) = fields.get(i)
    {
        return if en {
            format!("Check the value for {}.", field.label)
        } else {
            format!("请填写或检查「{}」。", field.label)
        };
    }
    template("parameter", "", en)
}
pub(super) fn response(code: u16, direct: bool, en: bool) -> String {
    use andthen_core::actions::service::{Response::*, andthen_http_response};
    let message = match code {
        2 => t(
            en,
            "无法解析服务响应，请核对接口格式。",
            "Could not read the response. Check the API format.",
        ),
        3 => t(
            en,
            "服务处理失败，请核对模型与输入后重试。",
            "The service failed. Check the model and input.",
        ),
        4 => t(
            en,
            "服务处理失败，已保留收到的片段。",
            "The service failed. Partial output has been kept.",
        ),
        5 => t(
            en,
            "回答未完整生成，已保留收到的片段。",
            "The answer is incomplete. Partial output has been kept.",
        ),
        6 => t(
            en,
            "服务没有返回文字内容。",
            "The service returned no text.",
        ),
        7 => t(
            en,
            "连接中断，已保留收到的片段。",
            "Connection interrupted. Partial output has been kept.",
        ),
        8 => t(
            en,
            "请使用 HTTPS 或本地回环地址，地址中不得包含密钥、查询参数或片段。",
            "Use HTTPS or a local loopback URL without credentials, query or fragment.",
        ),
        9 => t(
            en,
            "密钥格式不正确，请重新输入。",
            "Invalid key format. Enter the key again.",
        ),
        10 => t(
            en,
            "连接服务失败，请检查网络和服务地址。",
            "Could not connect. Check your network and endpoint.",
        ),
        _ => match andthen_http_response(
            match code {
                13 => 400,
                11 => 408,
                _ => code as isize,
            },
            direct && code != 13,
        ) {
            Redirect => t(
                en,
                "已拒绝地址重定向。请在设置里填写最终服务地址。",
                "Redirect blocked. Enter the final endpoint in Settings.",
            ),
            Auth => t(
                en,
                "认证失败，请在设置中检查 API Key。",
                "Authentication failed. Check your API key in Settings.",
            ),
            Timeout => t(
                en,
                "服务响应超时，请稍后重试。",
                "The service timed out. Try again later.",
            ),
            Request => t(
                en,
                "模型或请求格式不受支持，请核对模型名、图片数量和输入长度。",
                "Check the model name, image count and input length.",
            ),
            Limit => t(
                en,
                "服务限流，请稍后再试。",
                "Rate limited. Try again later.",
            ),
            DirectRejected => t(
                en,
                "服务拒绝了请求。请检查模型和输入。若不支持直接回答，请在 AI 服务中改回「服务默认」并新建会话。",
                "Check the model and input. If direct answers are unsupported, use the service default in a new conversation.",
            ),
            _ => t(
                en,
                "服务暂时不可用，请稍后重试。",
                "Service unavailable. Try again later.",
            ),
        },
    };
    message.into()
}
