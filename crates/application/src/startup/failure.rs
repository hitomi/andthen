//! Resolve catalog failures before reaching a platform dialog. A failed
//! preference read / handoff cannot be retried as an empty new library.
use std::path::Path;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Stop,
    Retry { previous: bool },
}

pub struct Failure<'a> {
    pub path: &'a Path,
    pub recovery: Recovery,
    reason: Reason,
}

enum Reason {
    Settings,
    Temporary,
    Missing,
    Storage(i32),
}

impl<'a> Failure<'a> {
    pub(super) fn settings(path: &'a Path) -> Self {
        Self {
            path,
            recovery: Recovery::Stop,
            reason: Reason::Settings,
        }
    }

    pub(super) fn catalog(
        path: &'a Path,
        code: i32,
        previous: bool,
        trial: bool,
        existing: bool,
    ) -> Self {
        let reason = match code {
            -2 if trial => Reason::Temporary,
            14 if existing => Reason::Missing,
            _ => Reason::Storage(code),
        };
        Self {
            path,
            recovery: if trial {
                Recovery::Stop
            } else {
                Recovery::Retry { previous }
            },
            reason,
        }
    }
    pub fn detail(&self, english: bool) -> String {
        let label = |zh: &str, en: &str| {
            if english {
                en.to_string()
            } else {
                zh.to_string()
            }
        };
        match self.reason {
            Reason::Settings => label(
                "无法读取或保存资料库位置。请检查设置目录及权限。",
                "Could not read or save the library location. Check the settings folder and its permissions.",
            ),
            Reason::Temporary => label(
                "临时资料库位置无效。请重新打开 AndThen。",
                "Invalid temporary library location. Reopen AndThen.",
            ),
            Reason::Missing => label(
                "找不到原有主库。请接回磁盘或核对位置，未创建空库。",
                "Library not found. Reconnect the drive or check its location. No empty library was created.",
            ),
            Reason::Storage(code) => match code {
                -1 => label("该记录已不存在。", "This item no longer exists."),
                -2 => label(
                    "资料库数据校验失败。",
                    "The library failed its integrity check.",
                ),
                -7 => label("不兼容的资料格式。", "Incompatible library format."),
                -8 => label("只读或无权访问。", "Read only or access denied."),
                -9 => label(
                    "此文件是备份快照。请从「存储管理」恢复到新目录，避免改写备份。",
                    "This is a backup. Use Storage Management to restore it to a new folder.",
                ),
                -10 => label(
                    "图片卷仍依赖其他日志文件。",
                    "The image volume still requires its journal files.",
                ),
                n if n > 0 => match n & 255 {
                    13 => label(
                        "存储空间不足。本次写入未完成。",
                        "There is not enough space to complete the write.",
                    ),
                    8 | 3 | 23 => label("没有写入权限。", "Write access was denied."),
                    5 | 6 => label(
                        "资料库正被使用，请稍后重试。",
                        "The library is in use. Try again later.",
                    ),
                    11 | 26 => label(
                        "数据损坏或文件不是有效资料库。",
                        "The file is damaged or is not a valid library.",
                    ),
                    _ => label(
                        &format!("资料库操作失败（{code}）。"),
                        &format!("Library operation failed ({code})."),
                    ),
                },
                _ => label(
                    &format!("资料库操作失败（{code}）。"),
                    &format!("Library operation failed ({code})."),
                ),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn error_actions_only_expose_recoverable_choices() {
        let path = Path::new("catalog");
        assert_eq!(Failure::settings(path).recovery, Recovery::Stop);
        let trial = Failure::catalog(path, -2, true, true, false);
        assert_eq!(trial.recovery, Recovery::Stop);
        assert!(trial.detail(false).contains("临时"));
        let missing = Failure::catalog(path, 14, true, false, true);
        assert_eq!(missing.recovery, Recovery::Retry { previous: true });
        assert!(missing.detail(true).contains("Reconnect"));
        assert!(
            !Failure::catalog(path, 14, false, false, false)
                .detail(true)
                .contains("Reconnect")
        );
        assert!(
            Failure::catalog(path, -9, false, false, true)
                .detail(true)
                .contains("backup")
        );
        assert!(
            Failure::catalog(path, 0x105, false, false, true)
                .detail(false)
                .contains("正被使用")
        );
    }
}
