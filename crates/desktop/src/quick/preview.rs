//! A passive companion to the quick-paste menu. Reuse the highlighted card's
//! rendered thumbnail, including when the original volume is offline.
use super::{
    Quick, State, Update,
    active::{self, Content, LIVE},
};
use crate::{overlay, platform::pin_panel::Panel};
use andthen_core::{
    Rect,
    input::placement::{andthen_input_fit, andthen_input_side},
};

fn bounds(menu: Rect, area: Rect, scale: f64) -> Option<Rect> {
    let area = Rect::new(
        area.x + 6.,
        area.y + 6.,
        area.width - 12.,
        area.height - 12.,
    );
    let room = (area.right() - menu.right()).max(menu.x - area.x) - 8.;
    let width = (368. * scale).min(room);
    let height = (300. * scale).min(area.height);
    let x = andthen_input_side(width, menu, area, 208. * scale);
    let frame = if x.is_finite() {
        Rect::new(x, menu.y + (menu.height - height) * 0.5, width, height)
    } else {
        // A narrow portrait display may have no useful space on either side.
        let below = menu.y - area.y - 8.;
        let above = area.top() - menu.top() - 8.;
        let height = height.min(below.max(above));
        let width = (368. * scale).min(area.width);
        let y = if below >= above {
            menu.y - 8. - height
        } else {
            menu.top() + 8.
        };
        Rect::new(menu.x + (menu.width - width) * 0.5, y, width, height)
    };
    (frame.width >= 96. && frame.height >= 96.).then(|| andthen_input_fit(frame, area))
}

fn placement(menu: &Panel) -> Option<Rect> {
    bounds(menu.frame(), menu.area()?, menu.dpi_ratio())
}

pub(super) fn reposition(owner: u64, menu: &Panel) {
    let Some(bounds) = placement(menu) else {
        active::close_preview(owner);
        return;
    };
    let panel = LIVE.with_borrow_mut(|live| {
        let preview = live.preview.as_mut().filter(|s| s.preview_for(owner))?;
        preview.bounds = bounds;
        preview.panel.clone()
    });
    if let Some(panel) = panel {
        panel.place(bounds);
    }
}

impl Quick {
    pub(super) fn sync_preview(&self) {
        if !matches!(self.data.mode.as_str(), "quick" | "cycle") {
            return;
        }
        let Some(image) = self.images.get(&self.data.selected) else {
            active::close_preview(self.token);
            return;
        };
        let Some((menu, existing)) = LIVE.with_borrow(|live| {
            let menu = live.palette.as_ref().filter(|s| s.id == self.token)?;
            let preview = live.preview.as_ref().filter(|s| s.preview_for(self.token));
            Some((menu.panel.clone()?, preview.map(|s| s.id)))
        }) else {
            // The initial projection precedes native placement. ready() will
            // present it once the menu is visible on the destination display.
            return;
        };
        if menu.screen_id().is_none() {
            return;
        }
        let state = State {
            mode: "paste-preview".into(),
            paste_preview: Some(image.clone()),
            ..Default::default()
        };
        if let Some(id) = existing {
            overlay::update(id, overlay::Frame::Input(Update::state(state)));
        } else if let Some(rect) = placement(&menu) {
            active::mount(Content::Preview(self.token), rect, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_switches_sides_on_the_menus_display() {
        let area = Rect::new(-1680., -600., 1680., 900.);
        for x in [-1670., -340.] {
            let menu = Rect::new(x, 60., 320., 230.);
            let preview = bounds(menu, area, 1.25).unwrap();
            assert!(area.encloses(preview));
            assert_eq!(preview.width, 460.);
            assert!(menu.intersection(preview).is_none());
            assert_eq!(preview.x > x, x == -1670.);
        }
    }

    #[test]
    fn portrait_preview_avoids_the_menu_or_stays_closed_when_space_is_exhausted() {
        let menu = Rect::new(40., 400., 320., 230.);
        let area = Rect::new(0., 0., 400., 700.);
        let preview = bounds(menu, area, 1.).unwrap();
        assert!(area.encloses(preview));
        assert!(preview.top() < menu.y);
        assert!(bounds(menu, menu, 1.).is_none());
    }
}
