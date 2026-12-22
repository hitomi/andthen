//! One GPUI-owned consent window, before startup or for the active library.
//! Closing the window or failing to create it always declines recording.
use crate::{
    chrome,
    library::{label, style},
};
use andthen_application::startup::Choice;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Root,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName;

struct Prompt(Option<AnyWindowHandle>);
impl Global for Prompt {}

struct Consent {
    first: bool,
    trial: bool,
    answer: Option<async_channel::Sender<Choice>>,
}

impl Consent {
    fn resolve(&mut self, choice: Choice) {
        if let Some(reply) = self.answer.take() {
            let _ = reply.try_send(choice);
        }
    }
}

pub(crate) fn open(first: bool, trial: bool, cx: &mut App, answer: impl FnOnce(Choice) + 'static) {
    if let Some(prompt) = cx.try_global::<Prompt>() {
        if let Some(win) = prompt.0 {
            let _ = win.update(cx, |_, w, _| w.activate_window());
        }
        return;
    }
    cx.set_global(Prompt(None));
    let size = size(px(516.), px(if first { 430. } else { 334. }));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        window_min_size: Some(size),
        ..chrome::options(label("剪贴板历史", "Clipboard History"))
    };
    let (sender, receiver) = async_channel::bounded(1);
    let opening = cx.open_window(options, move |w, cx| {
        chrome::install(w, cx);
        let owner = w.window_handle();
        cx.set_global(Prompt(Some(owner)));
        let view = cx.new(|cx: &mut Context<Consent>| {
            cx.on_release(move |view, cx| {
                if cx
                    .try_global::<Prompt>()
                    .is_some_and(|p| p.0 == Some(owner))
                {
                    cx.remove_global::<Prompt>();
                }
                view.resolve(Choice::Decline);
            })
            .detach();
            Consent {
                first,
                trial,
                answer: Some(sender),
            }
        });
        cx.new(|cx| Root::new(view, w, cx))
    });
    cx.activate(true);
    cx.spawn(async move |cx| {
        if opening.await.is_err() {
            cx.update(|cx| {
                if cx.try_global::<Prompt>().is_some_and(|p| p.0.is_none()) {
                    cx.remove_global::<Prompt>();
                }
            });
            answer(Choice::Decline);
            return;
        }
        answer(receiver.recv().await.unwrap_or(Choice::Decline));
    })
    .detach();
}
impl Render for Consent {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.trial {
            label(
                "复制的文字、图片、富文本、文件名和完整路径可能存入临时资料库。退出后不会自动接回，系统可能清理临时文件。",
                "Copied text, images, rich text, filenames and full paths may be saved to this temporary library. It won’t reopen automatically and the system may remove temporary files.",
            )
        } else {
            label(
                "复制的文字、图片、富文本、文件名和完整路径可能保存在本机资料库及备份中。记录会一直保留，直到你主动删除。",
                "Copied text, images, rich text, filenames and full paths may be kept in your local library and backups. History stays until you delete it.",
            )
        };
        div().size_full().flex().flex_col().bg(style::canvas(cx)).text_color(cx.theme().foreground).text_size(px(13.))
            .child(chrome::header(w,cx,false))
            .child(div().px(px(28.)).pb(px(22.)).flex_1().flex().flex_col().gap(px(12.)).line_height(px(19.))
                .child(div().flex().items_center().gap(px(12.))
                    .child(div().rounded(px(12.)).p(px(10.)).bg(style::paper(cx)).shadow(style::lift(cx,false))
                        .child(Icon::new(IconName::ClipboardList).size(px(24.)).text_color(cx.theme().primary)))
                    .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD)
                        .child(label("自动记录剪贴板内容？","Save clipboard history?"))))
                .child(body)
                .child(div().text_color(cx.theme().muted_foreground).child(label(
                    "AndThen 会跳过可识别的敏感内容。你可以暂停记录，或在隐私设置中排除应用。暂停会保留已有记录。",
                    "AndThen skips recognized sensitive content. Pause anytime or exclude apps in Privacy. Pausing keeps existing entries.")))
                .when(self.first,|v|v.child(div().rounded(px(12.)).bg(style::paper(cx)).p(px(12.)).shadow(style::lift(cx,false))
                    .child(label("临时试用使用独立的资料库，默认关闭自动记录。录屏默认存到临时目录。退出后不会自动接回，系统可能清理临时文件。",
                    "A trial uses a separate library with history off. Recordings default to temporary storage. The library won’t reopen automatically and the system may remove temporary files."))))
                .child(div().flex_1())
                .child(div().flex().items_center().gap(px(8.))
                    .when(self.first,|v|v.child(Button::new("trial").ghost().label(label("本次临时试用","Try temporarily"))
                        .on_click(cx.listener(|view,_,w,_| {view.resolve(Choice::Trial); w.remove_window();}))))
                    .child(div().flex_1())
                    .child(Button::new("skip").label(label("暂不开启","Not now")).on_click(cx.listener(|view,_,w,_| {view.resolve(Choice::Decline); w.remove_window();})))
                    .child(Button::new("enable").primary().label(label("开启自动记录","Enable history")).on_click(cx.listener(|view,_,w,_| {view.resolve(Choice::Enable); w.remove_window();})))))
    }
}
