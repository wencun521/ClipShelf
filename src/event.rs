//! 进程内事件：Windows 监听线程与标准输入线程都会向主循环投递事件。

use std::sync::mpsc::Sender;
use std::time::Instant;

use crate::domain::ClipboardCapture;

#[derive(Debug)]
pub enum AppEvent {
    /// 监听线程收到剪贴板变化，已读出内容和当时的剪贴板序列号。
    Clipboard {
        content: ClipboardCapture,
        seq: u32,
        source_exe: Option<String>,
        observed_at: Instant,
    },
    /// 剪贴板读取失败，只含诊断信息。
    ClipboardReadFailed(String),
    /// 监听窗口注册完成，可以开始接收通知。
    ListenerReady,
    /// 用户从控制台输入的一行命令。
    Input(String),
    /// 监听线程异常退出或监听注册失败。
    ListenerStopped(String),
}

pub type EventSender = Sender<AppEvent>;
