//! A document owns its tool, ink, selection and numbering. A transient toolbar
//! reads the same committed presentation without depending on the NSWindow
//! that initiated its refresh. No layers or native refs are stored here.
use super::*;
use andthen_core::graphics::style::Color;

pub(super) const NAMES: [&str; 15] = [
    "选择",
    "画笔",
    "矩形",
    "椭圆",
    "箭头",
    "直线",
    "文字",
    "序号",
    "马赛克",
    "模糊",
    "实色遮挡",
    "聚光灯",
    "局部放大镜",
    "尺寸标注",
    "图片水印",
];

#[derive(Clone, Copy)]
pub struct Toolbar {
    pub tool: &'static str,
    pub active: &'static str,
    pub ink: Ink,
    pub undo: bool,
    pub redo: bool,
    pub correction: bool,
    pub delete: Option<Uuid>,
}
pub(super) struct Tools {
    pub tool: u8,
    pub correction: u8,
    pub ink: Ink,
}
impl Default for Tools {
    fn default() -> Self {
        Self {
            tool: SELECT,
            correction: SELECT,
            ink: Ink {
                color: Color {
                    red: 1.,
                    green: 0.22,
                    blue: 0.19,
                },
                width: 4.,
                font: 30.,
                strength: 14.,
                magnification: 2.,
                opacity: 0.55,
                ..Default::default()
            },
        }
    }
}
impl Canvas {
    pub(super) fn ink(&self) -> Ink {
        Ink {
            next: self.next,
            ..self.tools.ink
        }
    }
    pub(super) fn active(&self) -> u8 {
        self.edit
            .as_ref()
            .map(|(_, mark)| mark.shape.tool)
            .or_else(|| {
                self.selected
                    .and_then(|i| self.page().marks.get(i))
                    .map(|m| m.shape.tool)
            })
            .unwrap_or(self.tools.tool)
    }
    pub(super) fn changed(&mut self) {
        self.tools.correction = self
            .page()
            .marks
            .last()
            .and_then(|m| m.stroke().correction(&m.path))
            .unwrap_or(SELECT);
    }
    pub(crate) fn cursor_tool(&self) -> u8 {
        self.tools.tool
    }
    pub(crate) fn has_selection(&self) -> bool {
        self.selected.is_some()
    }
    pub fn toolbar(&self) -> Toolbar {
        let idle = !self.unfinished();
        Toolbar {
            tool: NAMES[self.tools.tool as usize],
            active: NAMES[self.active() as usize],
            ink: self.ink(),
            undo: self.pages.candidate(false).is_some(),
            redo: self.pages.candidate(true).is_some(),
            correction: self.tools.correction != SELECT,
            delete: self
                .selected
                .filter(|_| idle)
                .and_then(|i| self.page().marks.get(i))
                .map(|m| Uuid::from_bytes(m.shape.id)),
        }
    }
}
