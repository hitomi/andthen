use super::*;

impl Picker {
    pub(super) fn body(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let selected = self.selected(cx).map(|item| item.id);
        let narrow = window.viewport_size().width < px(520.);
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .when(narrow, |body| body.flex_col())
            .child(
                div().flex_1().min_h_0().min_w_0().child(
                    List::new(&self.list)
                        .size_full()
                        .p_1()
                        .search_placeholder(t!("clipboard.search").into_owned()),
                ),
            )
            .when_some(selected, |body, item| {
                let content =
                    window.use_keyed_state(("quick-preview", item as u64), cx, |_, cx| {
                        Detail::new(item, cx)
                    });
                body.child(
                    div()
                        .id(("preview-scroll", item as u64))
                        .flex_none()
                        .when(narrow, |d| d.h(relative(0.42)).border_t_1())
                        .when(!narrow, |d| d.w(relative(0.44)).border_l_1())
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .size_full()
                                .p_3()
                                .child(content)
                                .overflow_y_scrollbar(),
                        ),
                )
            })
    }
}
