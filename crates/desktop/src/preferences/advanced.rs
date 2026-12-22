use super::*;

impl Preferences {
    pub(super) fn advanced(&self, body: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let Some(r) = self.data.ocr.as_ref() else {
            return body;
        };
        let column = |text: &str| div().min_w_0().flex_1().child(text.to_owned());
        let next_mode = if cfg!(windows) {
            div()
                .w(px(156.))
                .child(small(label("跟随系统语言", "System language"), cx))
        } else {
            div().w(px(156.)).child(picker(
                "ocr",
                flag(r.fast),
                &[
                    ("0", label("Vision 精确", "Vision Accurate")),
                    ("1", label("Vision 快速", "Vision Fast")),
                ],
            ))
        };
        let mut grid = group(cx)
            .child(
                line()
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(column(label("能力", "Capability")))
                    .child(column(label("当前使用", "In use")))
                    .child(div().w(px(156.)).child(label("下次启动", "Next launch"))),
            )
            .child(divider(cx))
            .child(
                line()
                    .min_h(px(46.))
                    .child(column(label("本地 OCR", "On-device OCR")))
                    .child(column(if r.current.is_empty() {
                        label("不可用", "Unavailable")
                    } else {
                        &r.current
                    }))
                    .child(next_mode),
            );
        for (name, value) in [
            (label("主库", "Catalog"), "SQLite"),
            (
                label("图片卷", "Image volumes"),
                label("SQLite 分卷", "SQLite volumes"),
            ),
            (
                label("全文检索", "Full-text search"),
                label("相邻字符索引", "Character bigrams"),
            ),
            (
                label("截图与录屏", "Screen capture"),
                if cfg!(windows) {
                    "Windows Graphics Capture"
                } else {
                    "ScreenCaptureKit"
                },
            ),
            (
                label("二维码识别", "Read QR codes"),
                if cfg!(windows) { "rqrr" } else { "Vision" },
            ),
            (label("二维码生成", "Generate QR codes"), "qrcodegen"),
            (
                label("AI 通信", "AI transport"),
                label("OpenAI 兼容", "OpenAI compatible"),
            ),
        ] {
            grid = grid.child(divider(cx)).child(
                line()
                    .min_h(px(37.))
                    .child(column(name))
                    .child(column(value))
                    .child(small(label("不变", "Unchanged"), cx).w(px(156.))),
            );
        }
        if !r.rejected.is_empty() {
            grid = grid
                .child(warning(&r.rejected, cx).child(action("retry", label("重新选择", "Retry"))));
        }
        if !r.issue.is_empty() {
            grid = grid.child(
                warning(&r.issue, cx).child(action("recheck", label("重新检查", "Check Again"))),
            );
        }
        if !r.previous.is_empty() {
            grid = grid.child(warning(&r.previous, cx))
        }
        if r.current.is_empty() {
            grid=grid.child(warning(label("本次启动未启用 OCR。仍可保存图片、查找已有文字和识别二维码。",
                "OCR is unavailable this session. You can still save images, search existing text and read QR codes."),cx));
        }
        if r.warn {
            grid=grid.child(warning(label("这台 Mac 的快速识别不支持简体中文。需要识别中文时，请选「Vision 精确」。",
                "Fast recognition on this Mac does not support Simplified Chinese. Use Vision Accurate for Chinese."),cx));
        }
        body.child(section(label("适配器","Adapters"),grid))
            .when(r.restart,|v|v.child(group(cx).py(px(10.)).gap(px(8.))
                .child(line()
                    .when(r.undo,|v|v.child(action("undo",label("撤销更改","Undo Changes"))))
                    .child(div().flex_1()).child(action("later",label("稍后重启","Restart Later")))
                    .child(Button::new("restart").small().primary().label(label("立即重启…","Restart Now…"))
                        .disabled(r.busy||!r.issue.is_empty())
                        .on_click(cx.listener(|s,_,w,cx|{
                            if let Some(r)=&s.data.ocr {
                                s.confirm=Some(Confirm::Restart(r.next.clone()));w.focus(&s.focus,cx);cx.notify();
                            }
                        }))))
                .when(r.busy,|v|v.child(small(label("请先完成或停止截图、录屏、导入、保存、资料库维护或 AI 回答。",
                    "Finish or stop captures, recordings, imports, saves, storage tasks and AI responses first."),cx)))))
            .child(small(label("选项自动保存，通过检查后下次启动时生效。已有识别文字继续保留。",
                "Changes are saved automatically and applied after checks at next launch. Existing text is retained."),cx))
    }
}
