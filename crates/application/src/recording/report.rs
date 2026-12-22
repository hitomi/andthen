//! A completed writer may be playable even when review, sound or registration
//! failed. Retain the path for inspection without deleting or replacing it.
use super::{
    Outcome,
    run::{Fault, Job, Signal, Work},
};
#[derive(Default)]
pub(super) struct Facts {
    pub(super) path: String,
    failure: String,
    sound: String,
    review: u8,
}

#[derive(Default)]
pub(super) struct Reports {
    pub warning: Option<std::sync::Arc<Warning>>,
    pub notice: Option<Notice>,
}
pub struct Warning {
    pub title: String,
    pub detail: String,
}
pub enum Notice {
    Saved,
    Warning(std::sync::Arc<Warning>),
    Failed(String),
}
impl Notice {
    pub fn message(&self, en: bool) -> String {
        match self {
            Self::Saved => if en {
                "Recording saved"
            } else {
                "录屏已保存"
            }
            .to_owned(),
            Self::Warning(w) => format!(
                "{}{}",
                w.title,
                if en {
                    ". See Recordings in the library for details."
                } else {
                    "。可在资料库「录屏」中查看详情。"
                }
            ),
            Self::Failed(error) => error.clone(),
        }
    }
}

impl Facts {
    pub(super) fn receive(
        &mut self,
        signal: Signal,
        next: &Work,
        detail: &str,
        audio: &str,
        review: u8,
        en: bool,
    ) -> Option<Notice> {
        let l = |a, b| if en { b } else { a };
        if next.job == Job::BindDirectory {
            self.path = detail.to_owned();
        }
        if next.remember || signal == Signal::SetupFailed {
            self.failure = detail.to_owned();
        }
        if matches!(
            signal,
            Signal::Missing | Signal::Unverified | Signal::Playable
        ) {
            self.review = review;
            self.sound = audio.to_owned();
        }
        if !matches!(next.job, Job::Deliver | Job::NoWriter | Job::Cancelled) {
            return None;
        }
        let outcome = next.outcome;
        if next.job == Job::Deliver {
            if outcome == Outcome::Saved as u8 {
                return Some(Notice::Saved);
            }
            if outcome == Outcome::RetrySetup as u8 {
                return None;
            }
        }
        let failure = match next.fault {
            Fault::Native => self.failure.as_str(),
            Fault::Setup => {
                if self.failure.is_empty() {
                    l("未能开始录制。", "Recording could not start.")
                } else {
                    &self.failure
                }
            }
            Fault::StartupDeadline => l("启动录制超时。", "Starting the recording timed out."),
            Fault::WriterDeadline => l("等待视频写入超时。", "Timed out waiting for video data."),
            Fault::FinishDeadline => l("等待录制结束超时。", "Finalizing the recording timed out."),
            Fault::FileReplaced => l(
                "录屏保存位置已变化，已停止录制。",
                "Recording stopped because the destination changed.",
            ),
            Fault::Unexpected => l("录制意外中断。", "Recording ended unexpectedly."),
            Fault::None => "",
        };
        if next.job == Job::Cancelled {
            return (!failure.is_empty()).then(|| {
                Notice::Failed(format!(
                    "{}{}",
                    failure,
                    l(" 未开始录制。", " Recording did not start.")
                ))
            });
        }
        let mut parts = vec![failure];
        let title = if next.job == Job::NoWriter {
            parts.push(l(
                "未收到写入开始通知，请检查录屏位置。",
                "No writer confirmation was received. Check the destination.",
            ));
            l("未能确认视频已写入", "Couldn’t verify video output")
        } else if outcome == Outcome::Replaced as u8 {
            parts.push(l(
                "未能加入资料库，请核对原文件。",
                "Check the original file. It was not added to the library.",
            ));
            l("视频位置或内容已变化", "The video moved or changed")
        } else if outcome == Outcome::Unverified as u8 {
            parts.push(match self.review {
                1 => l(
                    "在保存位置找不到视频文件。",
                    "No file found at the destination.",
                ),
                2 => l(
                    "录屏目录无法访问，请接回磁盘后检查。",
                    "The folder is unavailable. Reconnect the disk to check the recording.",
                ),
                3 => l(
                    "视频检查超时，请稍后检查。",
                    "Review timed out. Check the file later.",
                ),
                4 => l(
                    "无法确认当前文件是本次录制的视频。请检查原目录和文件。",
                    "Could not verify the original video. Check the recording folder.",
                ),
                _ => l(
                    "暂时无法确认录屏文件可播放，原文件未删除。",
                    "Playback could not be verified. The original file has been kept.",
                ),
            });
            l("录屏未能通过检查", "Couldn’t verify recording")
        } else {
            parts.push(&self.sound);
            if outcome == Outcome::NotRegistered as u8 {
                parts.push(detail);
                l(
                    "视频已保存，未能加入资料库",
                    "Video saved but not added to library",
                )
            } else if outcome == Outcome::Partial as u8 {
                l("已保留可播放的录制部分", "Playable part of recording saved")
            } else {
                l("录屏已保存，请检查声音", "Recording saved. Check the audio")
            }
        };
        parts.retain(|s| !s.is_empty());
        let mut detail = parts.join(" ");
        if !self.path.is_empty() {
            if !detail.is_empty() {
                detail.push('\n');
            }
            detail.push_str(&self.path);
        }
        Some(Notice::Warning(std::sync::Arc::new(Warning {
            title: title.into(),
            detail,
        })))
    }
}
