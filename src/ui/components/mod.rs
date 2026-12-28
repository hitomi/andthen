mod dropdown;
mod shortcuts;

pub(super) use dropdown::dropdown;
pub(super) use shortcuts::ShortcutEditor;

pub(super) fn shortcut_hint(mut title: String, binding: Option<&String>, cx: &gpui::App) -> String {
    if let Some(binding) = binding
        && let Ok(key) = gpui::Keystroke::parse_with_os(binding, cx.platform_info().os)
    {
        title.push_str("   ");
        title.push_str(&gpui_component::kbd::Kbd::format(&key));
    }
    title
}
