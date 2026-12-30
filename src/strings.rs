//! Every text the user sees, in both languages.

use serde::{Deserialize, Serialize};

use crate::store::Kind;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "zh")]
    Chinese,
    #[serde(rename = "en")]
    English,
}

impl Language {
    pub fn system() -> Self {
        match sys_locale::get_locale() {
            Some(locale) if locale.starts_with("zh") => Self::Chinese,
            _ => Self::English,
        }
    }

    pub fn strings(self) -> &'static Strings {
        match self {
            Self::Chinese => &CHINESE,
            Self::English => &ENGLISH,
        }
    }
}

macro_rules! strings {
    ($($name:ident: $chinese:literal, $english:literal;)*) => {
        pub struct Strings { $(pub $name: &'static str,)* }
        static CHINESE: Strings = Strings { $($name: $chinese,)* };
        static ENGLISH: Strings = Strings { $($name: $english,)* };
    };
}

strings! {
    // The list
    search_placeholder: "搜索剪贴板…", "Search clipboard…";
    pinned: "置顶", "Pinned";
    today: "今天", "Today";
    yesterday: "昨天", "Yesterday";
    results: "{} 个结果", "{} results";
    empty_text: "(空)", "(empty)";
    no_match: "没有找到匹配的内容", "No matching items";
    no_match_hint: "试试拼音、首字母或来源应用的名称", "Try initials or the name of the source app";
    history_empty: "剪贴板历史为空", "Clipboard history is empty";
    history_empty_hint: "复制一些内容开始吧", "Copy something to get started";

    // Kinds
    all_kinds: "全部类型", "All types";
    text: "文本", "Text";
    image: "图片", "Image";
    file: "文件", "File";
    link: "链接", "Link";
    color: "颜色", "Color";
    code: "代码", "Code";
    email: "邮箱", "Email";

    // Footer and actions
    paste: "粘贴", "Paste";
    paste_to: "粘贴到 {}", "Paste to {}";
    copy: "复制到剪贴板", "Copy to Clipboard";
    paste_plain: "以纯文本粘贴", "Paste as Plain Text";
    paste_keep: "粘贴并保持窗口打开", "Paste and Keep Window Open";
    open_link: "在浏览器中打开", "Open in Browser";
    write_email: "写邮件", "Write Email";
    open_file: "打开文件", "Open File";
    reveal_file: "在文件夹中显示", "Show in Folder";
    enlarge: "放大预览", "Enlarge Preview";
    shrink: "还原预览", "Shrink Preview";
    append: "追加到剪贴板", "Append to Clipboard";
    edit: "编辑内容", "Edit Content";
    rename: "重命名", "Rename";
    pin: "置顶", "Pin to Top";
    unpin: "取消置顶", "Unpin";
    save_as: "保存为文件…", "Save as File…";
    switch_view: "切换源码与预览", "Toggle Source and Preview";
    exclude_app: "不再记录来自 {} 的内容", "Stop Recording from {}";
    delete: "删除", "Delete";
    clear_all: "清空全部历史", "Clear All History";
    actions: "操作", "Actions";
    filter: "筛选", "Filter";
    paused: "已暂停记录", "Recording paused";
    settings: "设置", "Settings";
    search_actions: "搜索操作…", "Search actions…";
    no_action: "没有匹配的操作", "No matching actions";

    // Toasts
    copied: "已复制到剪贴板", "Copied to clipboard";
    pasted_kept: "已粘贴", "Pasted";
    appended: "已追加到剪贴板", "Appended to clipboard";
    updated: "内容已更新", "Content updated";
    renamed: "名称已更新", "Name updated";
    deleted: "已删除", "Deleted";
    undo: "撤销", "Undo";
    cleared: "历史已清空", "History cleared";
    pinned_toast: "已置顶", "Pinned to top";
    unpinned_toast: "已取消置顶", "Unpinned";
    saved: "文件已保存", "File saved";
    excluded: "不再记录来自 {} 的内容", "No longer recording from {}";
    failed: "操作失败：{}", "That failed: {}";
    allow_turn_on: "已复制。暂无法自动粘贴，需在系统设置中允许 Magpie。",
        "Copied. To paste for you, Magpie has to be turned on in System Settings.";
    allow_add: "已复制。暂无法自动粘贴，需在系统设置中点击「+」添加 Magpie，并允许它控制「{}」。",
        "Copied. To paste for you, click + in System Settings, add Magpie and let it control {}.";
    allow_target: "已复制。暂无法自动粘贴，需在系统设置中允许 Magpie 控制「{}」。",
        "Copied. To paste for you, Magpie has to be allowed to control {} in System Settings.";
    allow_agree: "已复制。桌面环境未允许 Magpie 模拟按键，请按 Ctrl+V 粘贴。",
        "Copied. The desktop doesn't let Magpie type for you; press Ctrl+V to paste.";
    go_allow: "去允许", "Open Settings";
    paste_unsupported: "这个桌面环境不允许应用模拟按键。内容已复制，请按 Ctrl+V 粘贴。",
        "This desktop doesn't let apps type for you. The content is copied; press Ctrl+V to paste.";

    // Preview
    select_entry: "选择一个条目查看详情", "Select an entry to view details";
    missing_file: "文件可能已被移动或删除", "The file may have been moved or deleted";
    cannot_preview: "无法预览", "Can't preview";
    locked_file: "暂无法读取该文件，需在系统设置的「文件与文件夹」中允许 Magpie。",
        "To read this file, Magpie has to be allowed under Files & Folders in System Settings.";
    unreadable_file: "没有读取该文件的权限", "You don't have permission to read this file";
    rendered: "预览", "Preview";
    source: "源码", "Source";
    formatted: "格式化", "Formatted";
    original: "原文", "Original";
    table: "表格", "Table";
    plain: "文本", "Text";
    rows_and_columns: "{} 行 × {} 列", "{} rows × {} columns";
    query_parameters: "查询参数", "Query parameters";
    contrast: "对比度", "Contrast";
    on_white: "白底", "On white";
    on_black: "黑底", "On black";
    folder_items: "{} 个项目", "{} items";
    folder_empty: "空文件夹", "Empty folder";

    // Information
    info_source: "来源", "Source";
    info_kind: "类型", "Type";
    info_path: "路径", "Path";
    info_files: "文件数", "Files";
    info_bytes: "大小", "Size";
    info_characters: "字符", "Characters";
    info_words: "词数", "Words";
    info_lines: "行数", "Lines";
    info_dimensions: "尺寸", "Dimensions";
    info_copies: "复制次数", "Times copied";
    info_last: "最近复制", "Last copied";
    info_first: "首次复制", "First copied";
    info_copied: "复制于", "Copied";
    info_format: "格式", "Format";
    rich_text: "保留格式", "Formatted";

    // Dialogs
    cancel: "取消", "Cancel";
    save: "保存", "Save";
    clear: "清空", "Clear";
    clear_title: "清空全部历史？", "Clear all history?";
    clear_message: "所有未置顶的记录将被永久删除，无法撤销。",
        "Every unpinned entry is deleted for good. This can't be undone.";
    name_placeholder: "输入名称，留空则恢复默认", "Enter a name, or leave empty to reset";
    characters_and_lines: "{} 字符 · {} 行", "{} characters · {} lines";

    // Settings
    general: "通用", "General";
    look: "外观", "Appearance";
    history: "历史记录", "History";
    privacy: "隐私", "Privacy";
    data: "数据", "Data";
    about: "关于", "About";
    version: "版本", "Version";
    repository: "开源仓库", "Source code";
    license: "许可证", "License";
    shortcuts: "快捷键", "Shortcuts";
    shortcut: "唤起窗口", "Toggle window";
    shortcut_hint: "在任意应用中打开或隐藏 Magpie", "Show or hide Magpie from any app";
    shortcut_recording: "按下新的快捷键…", "Press the new shortcut…";
    shortcut_failed: "这个快捷键已被占用", "This shortcut is taken";
    shortcut_desktop: "由系统管理", "Managed by the desktop";
    shortcut_change: "修改…", "Change…";
    shortcut_manual: "请在系统的键盘设置里添加快捷键，命令填写：{}",
        "Add a shortcut in the system keyboard settings that runs: {}";
    launch_at_login: "开机自启", "Launch at login";
    tray_icon: "显示菜单栏图标", "Show menu bar icon";
    tray_icon_hint: "隐藏后请用快捷键打开", "When hidden, use the shortcut";
    double_click: "双击条目", "Double-click an entry";
    double_click_paste: "直接粘贴", "Paste";
    double_click_copy: "仅复制", "Copy";
    language: "语言", "Language";
    theme: "主题", "Theme";
    theme_system: "自动", "System";
    theme_light: "浅色", "Light";
    theme_dark: "深色", "Dark";
    accent: "主题色", "Accent color";
    keep_entries: "最多保留", "Keep at most";
    keep_for: "保留时间", "Keep for";
    unlimited: "不限", "Unlimited";
    entries: "{} 条", "{} entries";
    days: "{} 天", "{} days";
    same_text: "已有相同内容的记录", "Another entry already has this text";
    excluded_apps: "不记录的应用", "Ignored apps";
    excluded_apps_hint: "密码管理器标记为机密的内容始终不会记录。在条目的操作菜单里可以添加应用。",
        "Content that password managers mark as confidential is never recorded. Add an app from the actions of an entry.";
    excluded_apps_unknown: "密码管理器标记为机密的内容始终不会记录。这个桌面环境不提供来源应用的信息，所以无法按应用排除。",
        "Content that password managers mark as confidential is never recorded. This desktop does not tell where something was copied, so apps cannot be ignored.";
    export: "导出历史记录", "Export history";
    export_button: "导出…", "Export…";
    import_button: "导入…", "Import…";
    export_hint: "保存为 JSON 文件", "Save as a JSON file";
    import: "导入历史记录", "Import history";
    import_hint: "自动跳过重复的记录", "Skips duplicates";
    clear_history: "清空历史记录", "Clear history";
    clear_button: "清空…", "Clear…";
    clear_hint: "已置顶的记录会保留", "Pinned entries are kept";
    exported: "已导出 {} 条记录", "Exported {} entries";
    imported: "已导入 {} 条新记录", "Imported {} new entries";
    imported_partly: "已导入 {} 条新记录，跳过 {} 条损坏的记录", "Imported {} new entries, skipped {} damaged ones";
    tagline: "简约的剪贴板", "A simple clipboard";

    // Updates
    check_updates: "检查更新", "Check for Updates";
    checking_updates: "正在检查更新", "Checking for updates";
    up_to_date: "已是最新版本", "You're up to date";
    check_failed: "无法获取更新，请稍后再试。", "Couldn't get updates. Try again later.";
    try_again: "再试", "Try Again";
    downloading_update: "正在下载 {}，已完成 {}%", "Downloading {}: {}%";
    update_ready: "{} 已下载，重启 Magpie 即可更新。", "{} is downloaded. Restart Magpie to update.";
    restart: "重启更新", "Restart";
    installing_update: "正在安装 {}", "Installing {}";
    update_available: "有新版本 {}", "{} is available";
    install_failed: "未能安装 {}，请前往下载后手动安装。", "Couldn't install {}. Download it and install it yourself.";
    download_update: "前往下载", "Download";
    automatic_updates: "自动更新", "Update automatically";
    automatic_updates_hint: "开启后，新版本会自动下载，并在下次启动时安装。",
        "New versions download by themselves and install the next time Magpie starts.";
    automatic_check: "自动检查更新", "Check for updates automatically";
    automatic_check_hint: "开启后，有新版本时会提醒你。", "Magpie tells you when there's a new version.";
    has_update: "有新版本", "Update available";
    updated_to: "已更新到 {}", "Updated to {}";

    // Tray menu
    tray_toggle: "打开/隐藏 Magpie", "Show / Hide Magpie";
    tray_settings: "设置…", "Settings…";
    tray_pause: "暂停记录", "Pause Recording";
    tray_restart: "重启并更新到 {}", "Restart and Update to {}";
    tray_download: "下载新版本 {}", "Download Version {}";
    quit: "退出", "Quit";
}

/// `template` with each `{}` replaced by the next value.
pub fn fill(template: &str, values: &[&str]) -> String {
    let mut parts = template.split("{}");
    let mut text = parts.next().unwrap_or_default().to_string();
    for (index, part) in parts.enumerate() {
        text.push_str(values.get(index).copied().unwrap_or_default());
        text.push_str(part);
    }
    text
}

impl Strings {
    pub fn kind(&self, kind: Kind) -> &'static str {
        match kind {
            Kind::Text => self.text,
            Kind::Image => self.image,
            Kind::File => self.file,
            Kind::Url => self.link,
            Kind::Color => self.color,
            Kind::Code => self.code,
            Kind::Email => self.email,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_fill_the_gaps_in_order() {
        assert_eq!(
            fill("{} 等 {} 个文件", &["a.txt", "3"]),
            "a.txt 等 3 个文件"
        );
        assert_eq!(fill("no gaps", &["x"]), "no gaps");
    }
}
