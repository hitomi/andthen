//! The application supplies an immutable workspace view and shared eligibility rules.
use super::{label, send};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

use andthen_application::management::{CAPACITIES, View, Volume};
use std::{ops::Deref, sync::Arc};

#[derive(Default)]
pub(super) struct StorageSnapshot(pub Arc<View>);
impl Deref for StorageSnapshot {
    type Target = View;
    fn deref(&self) -> &View {
        &self.0
    }
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(8.))
        .flex_shrink_0()
}

fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(9.))
        .flex_shrink_0()
}

fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .min_w_0()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn location(path: &str, cx: &App) -> impl IntoElement {
    let path = path.to_owned();
    caption(path.clone(), cx)
        .id(SharedString::from(format!("storage.path:{path}")))
        .truncate()
        .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(path.clone()).build(w, cx))
}

fn group(cx: &App) -> Div {
    column()
        .rounded(px(11.))
        .bg(super::style::paper(cx))
        .border_1()
        .border_color(super::style::edge(cx))
        .shadow(super::style::lift(cx, false))
        .p(px(15.))
        .gap(px(12.))
}

fn rule(cx: &App) -> Div {
    div().w_full().h(px(1.)).bg(cx.theme().border)
}

fn action(op: &'static str, name: &'static str, id: &str, value: &str) -> Button {
    let key = SharedString::from(format!("{op}:{id}"));
    let id = id.to_owned();
    let value = value.to_owned();
    Button::new(key)
        .small()
        .label(name)
        .on_click(move |_, _, _| send(op, &id, &value))
}

fn item(op: &'static str, name: &'static str, id: &str) -> PopupMenuItem {
    let id = id.to_owned();
    PopupMenuItem::new(name).on_click(move |_, _, _| send(op, &id, ""))
}

impl StorageSnapshot {
    fn button(&self, op: &'static str, name: &'static str) -> Button {
        action(op, name, "", "").disabled(self.busy)
    }

    fn toolbar(&self, cx: &App) -> Div {
        let mut tabs = row()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(10.))
            .bg(cx.theme().muted);
        for (op, name, selected) in [
            (
                "storage.volumes",
                label("图片卷", "Image Volumes"),
                !self.backups,
            ),
            (
                "storage.backups",
                label("备份与恢复", "Backup & Restore"),
                self.backups,
            ),
        ] {
            tabs = tabs.child(
                self.button(op, name)
                    .ghost()
                    .aria_selected(selected)
                    .px(px(11.))
                    .rounded(px(7.))
                    .when(selected, |b| b.bg(cx.theme().background).shadow_sm()),
            );
        }
        let refresh = label("刷新卷状态", "Refresh volumes");
        row()
            .px(px(20.))
            .h(px(55.))
            .child(tabs)
            .child(div().flex_1())
            .when(self.busy || self.refreshing, |r| {
                r.child(Spinner::new().small())
            })
            .child(
                Button::new("storage.refresh")
                    .small()
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .accessibility_label(refresh)
                    .tooltip(refresh)
                    .disabled(self.busy || self.refreshing)
                    .on_click(|_, _, _| send("storage.refresh", "", "")),
            )
    }

    fn overview(&self, cx: &App) -> Div {
        let target = self.target_bytes;
        let name = label("新卷目标容量", "New volume size");
        let capacity = Button::new("storage.capacity")
            .small()
            .label(self.target.clone())
            .accessibility_label(name)
            .disabled(self.busy)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for size in CAPACITIES {
                    menu = menu.item(
                        PopupMenuItem::new(format!("{size} GiB"))
                            .checked(size << 30 == target)
                            .on_click(move |_, _, _| {
                                send("storage.capacity", "", &size.to_string())
                            }),
                    );
                }
                menu
            });
        let display = label("在访达中显示", "Show in Finder");
        let count = format!("{} {}", self.records, label("条记录", "records"));
        group(cx)
            .child(
                row()
                    .child(Icon::new(IconName::Database).size(px(20.)))
                    .child(
                        column()
                            .gap(px(2.))
                            .child(title(label("本机主库", "Local library")))
                            .child(caption(count, cx)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.catalog.clone()),
                    ),
            )
            .child(
                row()
                    .child(div().flex_1().min_w_0().child(location(&self.path, cx)))
                    .child(
                        self.button("storage.show", display)
                            .ghost()
                            .icon(IconName::FolderOpen),
                    ),
            )
            .child(rule(cx))
            .child(row().child(name).child(div().flex_1()).child(capacity))
            .child(
                row()
                    .flex_wrap()
                    .child(self.button(
                        "storage.allocation",
                        label("统计空间占用", "Storage breakdown"),
                    ))
                    .child(self.button("storage.rebuild", label("重建索引", "Rebuild index"))),
            )
    }

    fn volume(&self, v: &Volume, cx: &App) -> Div {
        let moving = v.id == self.moving;
        let busy = self.busy;
        let Volume {
            online,
            external,
            sealed,
            local,
            ..
        } = *v;
        let can_move = self.allowed("migrate", v);
        let can_seal = self.allowed("seal", v);
        let can_purge = self.allowed("purge", v);
        let can_compact = self.allowed("compact", v);
        let status = if !online {
            label("离线", "Offline")
        } else if external {
            label("只读源卷", "Read only")
        } else if sealed {
            label("已封卷", "Sealed")
        } else {
            label("写入中", "Active")
        };
        let id = v.id.clone();
        let menu_label = format!("{} · {}", v.name, label("操作", "Actions"));
        let menu = Button::new(SharedString::from(format!("volume:{id}")))
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label(menu_label.clone())
            .tooltip(menu_label)
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                if online {
                    menu = menu.item(item(
                        "storage.verify",
                        label("校验原件", "Verify originals"),
                        &id,
                    ));
                    if external || !local {
                        menu = menu.item(
                            item(
                                "storage.copy",
                                label("复制到本机…", "Copy to this Mac…"),
                                &id,
                            )
                            .disabled(moving),
                        );
                    }
                    if !external {
                        if sealed {
                            menu = menu.item(
                                item(
                                    "storage.migrate",
                                    label("迁移到其他目录…", "Move to folder…"),
                                    &id,
                                )
                                .disabled(!can_move),
                            );
                        } else {
                            menu = menu.item(
                                item("storage.seal", label("提前封卷…", "Seal volume…"), &id)
                                    .disabled(!can_seal),
                            );
                        }
                        menu = menu
                            .separator()
                            .item(
                                item(
                                    "storage.purge",
                                    label("清理待删除原件…", "Remove unreferenced images…"),
                                    &id,
                                )
                                .danger()
                                .disabled(!can_purge),
                            )
                            .item(
                                item("storage.compact", label("回收空间…", "Reclaim space…"), &id)
                                    .disabled(!can_compact),
                            );
                    }
                    menu = menu.separator();
                }
                menu.item(
                    item("storage.attach", label("重新定位…", "Locate…"), &id).disabled(moving),
                )
            });
        let details = format!(
            "{} · {} {} · v{}",
            v.dates,
            v.images,
            label("张", "images"),
            v.version
        );
        let mut foot = Vec::new();
        if v.pending > 0 {
            foot.push(format!(
                "{} {}",
                v.pending,
                label("张待清理", "pending removal")
            ))
        }
        if !v.reusable.is_empty() {
            foot.push(format!("{} {}", v.reusable, label("可复用", "reusable")))
        }
        column()
            .gap(px(5.))
            .child(
                row()
                    .child(
                        Icon::new(IconName::HardDrive)
                            .size(px(16.))
                            .text_color(if online {
                                cx.theme().muted_foreground
                            } else {
                                cx.theme().warning
                            }),
                    )
                    .child(title(v.name.clone()).truncate())
                    .child(caption(status, cx))
                    .child(div().flex_1())
                    .child(v.size.clone())
                    .child(menu),
            )
            .child(caption(details, cx))
            .child(location(&v.path, cx))
            .when(!v.issue.is_empty(), |d| d.child(v.issue.clone()))
            .when(!foot.is_empty(), |d| d.child(caption(foot.join(" · "), cx)))
            .when(!online, |d| {
                d.child(
                    row().child(
                        action("storage.attach", label("接回…", "Reconnect…"), &v.id, "")
                            .disabled(busy || moving),
                    ),
                )
            })
    }

    fn inventory(&self, cx: &App) -> Div {
        let mut list = group(cx)
            .child(
                row()
                    .child(title(label("图片卷", "Image volumes")))
                    .child(div().flex_1())
                    .child(
                        self.button(
                            "storage.attach",
                            label("关联现有卷…", "Link existing volume…"),
                        )
                        .icon(IconName::FolderInput),
                    ),
            )
            .when(self.volumes.is_empty(), |d| {
                d.child(caption(
                    label(
                        "保存第一张图片时将自动创建图片卷。",
                        "Saving an image creates the first volume.",
                    ),
                    cx,
                ))
            });
        for v in &self.volumes {
            list = list.child(rule(cx)).child(self.volume(v, cx));
        }
        column().child(self.overview(cx)).child(list)
            .child(caption(label("删除记录只解除引用。清理原件后，空页可在卷内复用。选择回收空间可进一步缩小文件。","Deleting a record releases its references. Removing unused originals frees space inside the volume. Reclaim space to shrink the file."),cx))
    }

    fn pending_transfer(&self, cx: &App) -> Div {
        let ready = self.transfer_ready;
        let heading = if ready {
            label(
                "副本已校验 · 仍使用源卷",
                "Copy verified · Original still in use",
            )
        } else {
            label("迁移待核对", "Check the transfer")
        };
        group(cx)
            .child(title(heading))
            .child(location(&self.destination, cx))
            .when(!ready, |d| {
                d.child(if self.copy_unavailable {
                    label(
                        "副本已离线或发生变化，请接回并刷新。",
                        "The copy is offline or has changed. Reconnect and refresh.",
                    )
                } else {
                    label(
                        "源卷已离线或发生变化，请接回并刷新。",
                        "The source is offline or has changed. Reconnect and refresh.",
                    )
                })
            })
            .child(
                row()
                    .flex_wrap()
                    .child(
                        action(
                            "storage.keep",
                            if ready {
                                label("保留两份", "Keep both")
                            } else {
                                label("结束迁移", "End transfer")
                            },
                            &self.transfer,
                            "",
                        )
                        .disabled(self.busy),
                    )
                    .child(
                        action(
                            "storage.finish",
                            label("切换并移除源卷…", "Switch and remove source…"),
                            &self.transfer,
                            "",
                        )
                        .disabled(self.busy || !ready),
                    ),
            )
    }

    fn backup(&self, cx: &App) -> Div {
        let missing = self
            .volumes
            .iter()
            .filter(|v| !v.online && v.images > 0)
            .map(|v| format!("{} ({})", v.name, v.images))
            .collect::<Vec<_>>();
        column().child(group(cx)
            .child(title(label("备份当前资料库","Back up this library")))
            .child(caption(label("主库包含文字、时间线、缩略图和贴窗恢复副本。完整备份也会封存和校验图片卷。录屏文件、导出文件和密钥需另行保管。","The catalog contains text, timelines, thumbnails and pin recovery copies. A full backup also seals and verifies image volumes. Keep videos, exports and credentials separately."),cx))
            .when(self.pending>0,|d|d.child(label("完整备份前请先核对未完成的写入。","Resolve pending writes before a full backup.")))
            .when(!missing.is_empty(),|d|d.child(format!("{} {}",label("仍需接回","Reconnect"),missing.join(", "))))
            .child(row().flex_wrap()
                .child(self.button("storage.backup",label("备份主库…","Back up catalog…")))
                .child(self.button("storage.full",label("封卷并完整备份…","Seal and back up all…")).primary().disabled(self.busy||!self.can_backup)))
            .when(!self.latest.is_empty(),|d|d.child(rule(cx)).child(location(&self.latest,cx))
                .child(row().child(self.button("storage.latest",label("显示最近的备份","Show latest backup")).icon(IconName::FolderOpen)))))
            .child(group(cx).child(title(label("恢复与接回","Restore and reconnect")))
                .child(caption(label("选择备份中的 AndThen.sqlite，恢复到独立的新目录。缺卷时仍可检索文字。","Choose AndThen.sqlite in a backup to restore into a separate folder. Text remains searchable without the image volumes."),cx))
                .child(row().flex_wrap()
                    .child(self.button("storage.restore",label("从快照恢复…","Restore snapshot…")))
                    .child(self.button("storage.attach",label("接回图片卷…","Reconnect volume…")))
                    .child(self.button("storage.import",label("从备份复制卷…","Copy from backup…")))))
    }

    fn restoration(&self, cx: &App) -> Div {
        let mut report = group(cx)
            .child(title(label(
                "已恢复到独立资料库",
                "Restored to a separate library",
            )))
            .child(location(&self.restored, cx))
            .when(!self.warning.is_empty(), |d| d.child(self.warning.clone()))
            .when(self.missing > 0, |d| {
                d.child(format!(
                    "{} {}",
                    self.missing,
                    label("张原件待接回", "originals to reconnect")
                ))
            });
        for v in &self.results {
            report = report
                .child(rule(cx))
                .child(title(format!(
                    "{} · {} {}",
                    v.name,
                    v.images,
                    label("张", "images")
                )))
                .child(caption(v.source.clone(), cx))
                .child(v.result.clone())
                .when(!v.online, |d| {
                    d.when(!v.issue.is_empty(), |d| d.child(v.issue.clone()))
                        .child(
                            row().child(
                                action(
                                    "storage.reconnect",
                                    label("为新库接回…", "Reconnect to restored library…"),
                                    &v.id,
                                    &self.restored,
                                )
                                .disabled(self.busy),
                            ),
                        )
                });
        }
        report.child(
            row()
                .flex_wrap()
                .child(
                    action(
                        "storage.openRestored",
                        label("在访达中显示", "Show in Finder"),
                        "",
                        &self.restored,
                    )
                    .disabled(self.busy),
                )
                .child(
                    action(
                        "storage.switch",
                        label("切换资料库…", "Switch library…"),
                        "",
                        &self.restored,
                    )
                    .primary()
                    .disabled(self.busy),
                ),
        )
    }
}

pub(super) fn render(s: &StorageSnapshot, _w: &mut Window, cx: &mut App) -> Div {
    let report = if s.backups { &s.restored } else { &s.transfer };
    let mut body = column()
        .w_full()
        .max_w(px(760.))
        .p(px(20.))
        .pt(px(3.))
        .gap(px(14.));
    if !s.issues.is_empty() {
        body = body.child(
            group(cx)
                .child(title(label("需要核对", "Review required")))
                .children(s.issues.clone())
                .children(s.saves.iter().map(|save| {
                    let (command, text) = if save.expired_source {
                        ("storage.discardSave", label("放弃保存…", "Discard save…"))
                    } else {
                        (
                            "storage.authorize",
                            label("重新授权保存…", "Authorize save…"),
                        )
                    };
                    row().child(save.label.clone()).child(
                        action(
                            command,
                            text,
                            &save.key.to_string(),
                            &save.generation.to_string(),
                        )
                        .disabled(s.busy || !s.loaded),
                    )
                }))
                .child(row().child(s.button(
                    "storage.recover",
                    label("重新核对未完成的写入", "Review pending writes"),
                ))),
        );
    }
    if !report.is_empty() {
        body = body.child(if s.backups {
            s.restoration(cx)
        } else {
            s.pending_transfer(cx)
        });
    }
    if s.loaded {
        body = body.child(if s.backups {
            s.backup(cx)
        } else {
            s.inventory(cx)
        });
    } else if !s.refreshing {
        body = body.child(caption(
            label(
                "无法读取卷目录，请刷新。",
                "Couldn’t read the volume list. Refresh to try again.",
            ),
            cx,
        ));
    }
    let failed = !s.error.is_empty();
    let message = if failed { &s.error } else { &s.status };
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .text_size(px(13.))
        .child(s.toolbar(cx))
        .child(
            div()
                .id(SharedString::from(format!(
                    "storage-scroll-{}-{report}",
                    s.backups
                )))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .child(body)
                .overflow_y_scrollbar(),
        )
        .when(!message.is_empty(), |d| {
            d.child(
                div()
                    .absolute()
                    .bottom(px(18.))
                    .left(px(22.))
                    .right(px(22.))
                    .flex()
                    .justify_center()
                    .child(
                        row()
                            .occlude()
                            .max_w(px(600.))
                            .min_w_0()
                            .rounded(px(11.))
                            .shadow_md()
                            .bg(cx.theme().popover)
                            .border_1()
                            .border_color(cx.theme().border)
                            .p(px(12.))
                            .when(failed, |d| d.text_color(cx.theme().danger))
                            .child(div().min_w_0().flex_1().child(message.clone()))
                            .when(failed || !s.busy, |d| {
                                d.child(
                                    Button::new("storage.dismiss")
                                        .ghost()
                                        .small()
                                        .icon(IconName::X)
                                        .accessibility_label(label("关闭", "Dismiss"))
                                        .on_click(|_, _, _| send("storage.dismiss", "", "")),
                                )
                            }),
                    ),
            )
        })
}
