//! Localized failure descriptions shared by both desktop adapters.

pub(super) fn failure(code: i32, en: bool) -> String {
    let label = |zh, english| if en { english } else { zh };
    match code {
        -25 => label(
            "恢复仅支持空目录。当前资料库不会被覆盖。",
            "Choose an empty folder. The current library won't be overwritten.",
        ),
        -16 => label(
            "请选择备份生成的 AndThen.sqlite 快照，当前资料库不能作为备份。",
            "Choose an AndThen.sqlite backup snapshot, not the live catalog.",
        ),
        -12 => label(
            "备份或目标位置已变化，请重新选择。",
            "The backup or destination changed. Select it again.",
        ),
        -10 => label(
            "备份有未处理的日志，请先在原位置完成恢复。",
            "Finish journal recovery at the source before restoring this backup.",
        ),
        -8 => label(
            "无法访问备份或写入恢复位置，请检查权限。",
            "Check access to the backup and write permission at the destination.",
        ),
        13 => label("恢复位置空间不足。", "The destination is out of space."),
        _ => {
            return format!(
                "{} ({code})",
                label(
                    "备份无法读取或核验失败，请检查文件及磁盘。",
                    "Could not read or verify the backup. Check the file and disk."
                )
            );
        }
    }
    .into()
}
