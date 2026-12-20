//! 历史记录的右键菜单。

use cpui::{IconName, Ui};

use crate::app::Action;
use crate::domain::ItemKind;

/// 菜单只需要记录的展示快照，避免在菜单闭包里借用列表或详情。
#[derive(Debug, Clone, Copy)]
pub(crate) struct MenuTarget {
    pub(crate) id: i64,
    pub(crate) kind: ItemKind,
    pub(crate) can_preview: bool,
    pub(crate) pinned: bool,
    pub(crate) favorite: bool,
    pub(crate) has_note: bool,
    pub(crate) has_source: bool,
}

/// 菜单选择。详情和备注由调用方打开对应面板。
#[derive(Debug, Clone, Copy)]
pub(crate) enum MenuChoice {
    Action(Action),
    Detail(i64),
    EditNote(i64),
}

/// 在一个已经打开的菜单面板里声明动作，返回本次选中的条目。
pub(crate) fn items(ui: &mut Ui<'_>, target: MenuTarget) -> Option<MenuChoice> {
    let mut choice = None;

    // 取用
    if ui.menu_item("粘贴").icon(IconName::Clipboard).clicked() {
        choice = Some(MenuChoice::Action(Action::Paste(target.id)));
    }
    match target.kind {
        ItemKind::Files => {
            if ui
                .menu_item("粘贴为路径")
                .icon(IconName::FileText)
                .clicked()
            {
                choice = Some(MenuChoice::Action(Action::PasteAsPath(target.id)));
            }
            if ui.menu_item("复制文件").icon(IconName::Copy).clicked() {
                choice = Some(MenuChoice::Action(Action::Copy(target.id)));
            }
            if ui.menu_item("复制路径").icon(IconName::Link).clicked() {
                choice = Some(MenuChoice::Action(Action::CopyPath(target.id)));
            }
        }
        ItemKind::Image => {
            if ui.menu_item("复制图片").icon(IconName::Copy).clicked() {
                choice = Some(MenuChoice::Action(Action::Copy(target.id)));
            }
        }
        ItemKind::Text => {
            if ui.menu_item("复制").icon(IconName::Copy).clicked() {
                choice = Some(MenuChoice::Action(Action::Copy(target.id)));
            }
        }
    }

    // 查看/导出
    ui.menu_separator();
    if ui.menu_item("详情").icon(IconName::Eye).clicked() {
        choice = Some(MenuChoice::Detail(target.id));
    }
    if target.can_preview && ui.menu_item("预览").icon(IconName::Expand).clicked() {
        choice = Some(MenuChoice::Action(Action::Preview(target.id)));
    }
    match target.kind {
        ItemKind::Image => {
            if ui.menu_item("另存为图片…").icon(IconName::Save).clicked() {
                choice = Some(MenuChoice::Action(Action::SaveImage(target.id)));
            }
        }
        ItemKind::Files => {
            if ui
                .menu_item("打开所在位置")
                .icon(IconName::FolderOpen)
                .clicked()
            {
                choice = Some(MenuChoice::Action(Action::RevealFiles(target.id)));
            }
        }
        ItemKind::Text => {}
    }

    // 整理
    ui.menu_separator();
    if ui
        .menu_item(if target.has_note {
            "编辑备注"
        } else {
            "添加备注"
        })
        .icon(IconName::Edit)
        .clicked()
    {
        choice = Some(MenuChoice::EditNote(target.id));
    }
    if ui
        .menu_item(if target.favorite {
            "取消收藏"
        } else {
            "收藏"
        })
        .icon(IconName::Star)
        .clicked()
    {
        choice = Some(MenuChoice::Action(Action::Favorite(
            target.id,
            !target.favorite,
        )));
    }
    if ui
        .menu_item(if target.pinned {
            "取消置顶"
        } else {
            "置顶"
        })
        .icon(IconName::Pin)
        .clicked()
    {
        choice = Some(MenuChoice::Action(Action::Pin(target.id, !target.pinned)));
    }
    if target.has_source
        && ui
            .menu_item("不记录此来源应用")
            .icon(IconName::Pause)
            .clicked()
    {
        choice = Some(MenuChoice::Action(Action::ExcludeSource(target.id)));
    }

    // 危险
    ui.menu_separator();
    if ui
        .menu_item("删除")
        .icon(IconName::Trash)
        .danger()
        .clicked()
    {
        choice = Some(MenuChoice::Action(Action::Delete(target.id)));
    }

    choice
}
