//! 设置窗口：左侧档案列表，右侧规则表与通用设置。
//!
//! 改的是 `draft`（配置副本），「保存并应用」才写回配置并重建悬浮窗；
//! 「取消」直接关窗口，草稿丢掉。

use cpui::{Color, FileDialog, IconName, Options, Style, TableColumn, Ui};

use std::path::Path;

use crate::app::DropLite;
use crate::model::{self, Action, Config, Conflict, Profile, Rule};
use crate::process;

/// 左栏宽度。
const SIDEBAR_WIDTH: f32 = 212.0;

/// 新档案可以挑的图标颜色。
const ICON_COLORS: [Color; 8] = [
    Color::hex(0x4A90D9),
    Color::hex(0x2FB6A8),
    Color::hex(0x48B36B),
    Color::hex(0xD9A441),
    Color::hex(0xE07B39),
    Color::hex(0xDE5B5B),
    Color::hex(0x9B7BE0),
    Color::hex(0x7A8794),
];

/// 动作下拉的选项，顺序与枚举一致。
const ACTIONS: [(Action, &str); 8] = [
    (Action::Move, "移动"),
    (Action::Copy, "复制"),
    (Action::Recycle, "移入回收站"),
    (Action::Compress, "压缩为 ZIP"),
    (Action::Extract, "解压 ZIP"),
    (Action::Rename, "重命名"),
    (Action::Open, "打开"),
    (Action::Ignore, "忽略"),
];

/// 冲突策略下拉的选项。
const CONFLICTS: [(Conflict, &str); 3] = [
    (Conflict::AutoRename, "自动重命名"),
    (Conflict::Overwrite, "覆盖"),
    (Conflict::Skip, "跳过"),
];

/// 设置窗口的状态（存在应用里，窗口关掉再开仍然接着改）。
#[derive(Default)]
pub struct Settings {
    /// 窗口当前是否开着。
    pub open: bool,
    /// 打开时聚焦的档案 id。
    pub focus_profile: Option<String>,
    /// 编辑中的配置副本。
    pub draft: Config,
    /// 选中的档案序号。
    pub selected_profile: usize,
    /// 选中的规则序号。
    pub selected_rule: Option<usize>,
    /// 正在编辑的规则。
    pub rule_draft: Option<RuleDraft>,
    /// 正在输入的档案名。
    pub name_draft: Option<NameDraft>,
    /// 等待确认删除的档案序号。
    pub confirm_delete: Option<usize>,
    /// 正在编辑的图标颜色（`0xRRGGBB`）。
    pub icon_color: u32,
    /// `icon_color` 是从哪个档案同步来的。
    pub icon_color_source: Option<String>,
}

impl Settings {
    /// 用当前配置开一份新草稿。
    pub fn begin(&mut self, config: &Config, focus: Option<&str>) {
        self.draft = config.clone();
        self.selected_profile = focus
            .and_then(|id| {
                (self.draft.profiles.iter())
                    .position(|profile| profile.id == id)
            })
            .unwrap_or(0);
        self.selected_rule = None;
        self.rule_draft = None;
        self.name_draft = None;
        self.confirm_delete = None;
        self.icon_color_source = None;
    }
}

/// 规则编辑草稿。
pub struct RuleDraft {
    /// `Some` 表示改已有规则。
    pub index: Option<usize>,
    /// 规则内容。
    pub rule: Rule,
    /// 试运行的输入：文件名或完整路径。
    pub probe: String,
}

/// 档案名输入草稿。
pub struct NameDraft {
    /// `Some` 表示重命名已有档案。
    pub index: Option<usize>,
    /// 输入内容。
    pub value: String,
}

/// 设置窗口的窗口参数。
pub fn options() -> Options {
    Options::new("DropLite — 设置")
        .size(920, 660)
        .min_size(780, 560)
}

/// 设置窗口里需要落到数据上的操作。
enum Step {
    None,
    MoveRule(isize),
    DeleteRule,
    Preset(usize),
}

/// 显示设置窗口。
pub fn show(app: &mut DropLite, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let mut step = Step::None;
    let mut save = false;
    let mut cancel = false;

    // 选择文件夹对话框（异步返回）
    if let Some(path) = ui
        .file_dialog_result("pick-folder")
        .and_then(|paths| paths.first().cloned())
    {
        if let Some(draft) = app.settings.rule_draft.as_mut() {
            draft.rule.target_path = path.display().to_string();
        }
    }

    {
        let state = &mut app.settings;

        if state.selected_profile >= state.draft.profiles.len() {
            state.selected_profile = state.draft.profiles.len().saturating_sub(1);
        }
        let profile_before = state.selected_profile;

        ui.row().h_fill().children(|ui| {
            // -------------------------------------------------- 左栏：档案
            sidebar(ui, state);

            // -------------------------------------------------- 右栏：内容
            ui.container(Style::column().fill()).children(|ui| {
                ui.container(Style::column().fill().p(18).gap(12))
                    .children(|ui| {
                        let index = state.selected_profile;
                        let Some(current) = state.draft.profiles.get(index) else {
                            empty_profiles(ui);
                            return;
                        };
                        let name = current.name.clone();
                        let id = current.id.clone();
                        let rules: Vec<Rule> = current.destinations.clone();
                        let (red, green, blue) = current.icon_rgb();
                        if state.icon_color_source.as_deref() != Some(id.as_str()) {
                            state.icon_color_source = Some(id);
                            state.icon_color =
                                (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue);
                        }

                        // 标题：颜色 + 名称 + 改名 / 删除
                        ui.row().w_fill().items_center().gap(12).children(|ui| {
                            let mut color = Color::hex(state.icon_color);
                            let before = color;
                            ui.color_picker(&mut color)
                                .presets(&ICON_COLORS)
                                .tooltip("图标颜色");
                            if color != before {
                                let (red, green, blue) = rgb(color);
                                state.icon_color = (u32::from(red) << 16)
                                    | (u32::from(green) << 8)
                                    | u32::from(blue);
                                if let Some(profile) = state.draft.profiles.get_mut(index) {
                                    profile.set_icon_rgb(red, green, blue);
                                }
                            }
                            ui.column().gap(2).children(|ui| {
                                ui.text(&name).text_size(20.0).font_semibold();
                                ui.text(format_args!("{} 条规则", rules.len()))
                                    .text_sm()
                                    .text_color(theme.muted_foreground);
                            });
                            ui.spacer();
                            if ui.button("重命名").outline().small().clicked() {
                                state.name_draft = Some(NameDraft {
                                    index: Some(index),
                                    value: name.clone(),
                                });
                                ui.open_dialog("profile-name");
                            }
                            if ui.button("删除档案").danger().small().clicked() {
                                state.confirm_delete = Some(index);
                            }
                        });

                        // 悬浮图标：开关 + 大小靠在一起
                        ui.row().w_fill().items_center().gap(16).children(|ui| {
                            ui.switch(
                                &mut state.draft.profiles[index].show_icon,
                                "在桌面上显示悬浮图标",
                            );
                            ui.row().items_center().gap(6).children(|ui| {
                                ui.text("图标大小")
                                    .text_sm()
                                    .text_color(theme.muted_foreground);
                                ui.number_input(
                                    &mut state.draft.icon_size,
                                    model::ICON_SIZE_MIN..=model::ICON_SIZE_MAX,
                                )
                                .w(76.0);
                            });
                        });

                        // 规则：标题 + 操作 + 表
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            ui.text("规则").font_semibold();
                            ui.text("自上而下，第一条命中生效")
                                .text_sm()
                                .text_color(theme.muted_foreground);
                            ui.spacer();
                            if ui.button("添加规则").primary().small().clicked() {
                                state.rule_draft = Some(RuleDraft {
                                    index: None,
                                    rule: Rule::default(),
                                    probe: String::new(),
                                });
                                ui.open_dialog("rule-editor");
                            }
                            let presets = ui.button("常用分类").outline().small().response();
                            ui.dropdown_menu(&presets).children(|ui| {
                                for (preset_index, preset) in model::PRESETS.iter().enumerate() {
                                    if ui.menu_item(preset.name).clicked() {
                                        step = Step::Preset(preset_index);
                                    }
                                }
                            });
                        });

                        if rules.is_empty() {
                            empty_rules(ui, &theme, &mut step);
                        } else {
                            let columns = [
                                TableColumn::new("序号").w(40),
                                TableColumn::new("名称").w(132),
                                TableColumn::new("动作").w(96),
                                TableColumn::new("掩码").w(140),
                                TableColumn::new("目标"),
                            ];
                            let mut selected = state.selected_rule;
                            let table = ui
                                .table(&columns, rules.len())
                                .selected(&mut selected)
                                .h_fill()
                                .show(|row, row_index| {
                                    let rule = &rules[row_index];
                                    row.text(row_index + 1);
                                    row.text(&rule.name);
                                    row.text(rule.action.label());
                                    row.text(rule.pattern_label()).truncate();
                                    row.text(rule.target_label()).truncate();
                                });
                            state.selected_rule = selected;
                            if let Some(row_index) = table.activated() {
                                if let Some(rule) = rules.get(row_index) {
                                    state.rule_draft = Some(RuleDraft {
                                        index: Some(row_index),
                                        rule: rule.clone(),
                                        probe: String::new(),
                                    });
                                    ui.open_dialog("rule-editor");
                                }
                            }

                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                let has_selection = state.selected_rule.is_some();
                                if ui
                                    .button("上移")
                                    .outline()
                                    .small()
                                    .disabled(!has_selection)
                                    .clicked()
                                {
                                    step = Step::MoveRule(-1);
                                }
                                if ui
                                    .button("下移")
                                    .outline()
                                    .small()
                                    .disabled(!has_selection)
                                    .clicked()
                                {
                                    step = Step::MoveRule(1);
                                }
                                if ui
                                    .button("编辑")
                                    .outline()
                                    .small()
                                    .disabled(!has_selection)
                                    .clicked()
                                {
                                    if let Some(row_index) = state.selected_rule {
                                        if let Some(rule) = rules.get(row_index) {
                                            state.rule_draft = Some(RuleDraft {
                                                index: Some(row_index),
                                                rule: rule.clone(),
                                                probe: String::new(),
                                            });
                                            ui.open_dialog("rule-editor");
                                        }
                                    }
                                }
                                if ui
                                    .button("删除")
                                    .danger()
                                    .small()
                                    .disabled(!has_selection)
                                    .clicked()
                                {
                                    step = Step::DeleteRule;
                                }
                                ui.spacer();
                                ui.text(format_args!("共 {} 条", rules.len()))
                                    .text_sm()
                                    .text_color(theme.muted_foreground);
                            });
                        }
                    });

                // 底栏：通用设置 + 保存 / 取消
                ui.separator();
                ui.container(
                    Style::row()
                        .w_fill()
                        .items_center()
                        .px(16)
                        .py(12)
                        .gap(14),
                )
                .children(|ui| {
                    ui.switch(&mut state.draft.start_with_windows, "开机自启");
                    ui.switch(
                        &mut state.draft.show_notifications,
                        "处理完成后显示通知气泡",
                    );
                    ui.spacer();
                    if ui.button("取消").outline().clicked() {
                        cancel = true;
                    }
                    if ui.button("保存并应用").primary().clicked() {
                        save = true;
                    }
                });
            });
        });

        if profile_before != state.selected_profile {
            state.selected_rule = None;
        }

        // ---------------------------------------------------- 档案名对话框
        let mut name_commit: Option<(Option<usize>, String)> = None;
        let mut name_cancel = false;
        if let Some(draft) = state.name_draft.as_mut() {
            let title = if draft.index.is_some() {
                "重命名档案"
            } else {
                "新建档案"
            };
            let _ = ui.dialog("profile-name").title(title).children(|ui| {
                ui.field("档案名称").children(|ui| {
                    ui.text_input(&mut draft.value).autofocus().w_fill();
                });
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if ui.button("取消").outline().clicked() {
                        name_cancel = true;
                    }
                    if ui.button("确定").primary().clicked() {
                        name_commit = Some((draft.index, draft.value.trim().to_owned()));
                    }
                });
            });
        }
        if let Some((index, value)) = name_commit {
            state.name_draft = None;
            ui.close_dialog("profile-name");
            if !value.is_empty() {
                match index {
                    Some(index) => {
                        if let Some(profile) = state.draft.profiles.get_mut(index) {
                            profile.name = value;
                        }
                    }
                    None => {
                        let mut profile = Profile {
                            name: value,
                            ..Profile::default()
                        };
                        let hue = (state.draft.profiles.len() * 67) % 360;
                        let (red, green, blue) = hue_color(hue as i32);
                        profile.set_icon_rgb(red, green, blue);
                        // 别把新图标压在已有图标身上。
                        if let Some(last) = state.draft.profiles.last() {
                            profile.x = last.x + 12;
                            profile.y = last.y + 12;
                        }
                        state.draft.profiles.push(profile);
                        state.selected_profile = state.draft.profiles.len() - 1;
                        state.selected_rule = None;
                    }
                }
            }
        } else if name_cancel {
            state.name_draft = None;
            ui.close_dialog("profile-name");
        }

        // ---------------------------------------------------- 规则编辑对话框
        let mut rule_commit = false;
        let mut rule_cancel = false;
        let mut pick_folder = false;
        if let Some(draft) = state.rule_draft.as_mut() {
            let title = if draft.index.is_some() {
                "编辑规则"
            } else {
                "新建规则"
            };
            let _ = ui.dialog("rule-editor").title(title).children(|ui| {
                ui.form().children(|ui| {
                    // 「重命名」时这个字段是模板，其余的才是文件夹。
                    let target_hint = if draft.rule.action == Action::Rename {
                        "重命名模板，例如 {name}_done{ext}"
                    } else {
                        "绝对路径；也可相对拖入文件所在文件夹，例如 picture 或 ..\\归档"
                    };
                    ui.field("名称").children(|ui| {
                        ui.text_input(&mut draft.rule.name).w_fill();
                    });
                    ui.field("动作").children(|ui| {
                        ui.select(&mut draft.rule.action, &ACTIONS).w_fill();
                    });
                    ui.field("文件掩码")
                        .description("分号分隔，例如 *.jpg;*.png；留空匹配全部")
                        .children(|ui| {
                            ui.text_input(&mut draft.rule.pattern).w_fill();
                        });
                    ui.field("目标文件夹")
                        .description(target_hint)
                        .children(|ui| {
                            ui.row().w_fill().gap(8).children(|ui| {
                                ui.text_input(&mut draft.rule.target_path).w_fill();
                                if ui.button("浏览…").outline().clicked() {
                                    pick_folder = true;
                                }
                            });
                        });
                    ui.field("ZIP 文件名")
                        .description("只在「压缩为 ZIP」时使用，留空为 Archive {date:yyyy-MM-dd}")
                        .children(|ui| {
                            ui.text_input(&mut draft.rule.zip_name).w_fill();
                        });
                    ui.field("目标已存在时").children(|ui| {
                        ui.select(&mut draft.rule.conflict, &CONFLICTS).w_fill();
                    });
                    ui.field("试运行")
                        .description("输入一个文件名或完整路径，看看这条规则会怎么处理它")
                        .children(|ui| {
                            ui.text_input(&mut draft.probe)
                                .placeholder("例如 photo.jpg")
                                .w_fill();
                        });
                    if !draft.probe.trim().is_empty() {
                        let explained =
                            process::explain(&draft.rule, Path::new(draft.probe.trim()));
                        ui.text(&explained.message)
                            .text_sm()
                            .text_color(if explained.matched {
                                theme.success
                            } else {
                                theme.warning
                            });
                        if let Some(location) = &explained.location {
                            ui.text(location).text_sm().text_color(theme.muted_foreground);
                        }
                    }
                    ui.text(draft.rule.action.hint()).text_sm().muted();
                });
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if ui.button("取消").outline().clicked() {
                        rule_cancel = true;
                    }
                    if ui.button("确定").primary().clicked() {
                        rule_commit = true;
                    }
                });
            });
        }
        if pick_folder {
            ui.show_file_dialog(
                "pick-folder",
                FileDialog::open_folder().title("选择目标文件夹"),
            );
        }
        if rule_commit {
            if let Some(draft) = state.rule_draft.take() {
                let index = state.selected_profile;
                if let Some(profile) = state.draft.profiles.get_mut(index) {
                    match draft.index {
                        Some(row) if row < profile.destinations.len() => {
                            profile.destinations[row] = draft.rule;
                            state.selected_rule = Some(row);
                        }
                        _ => {
                            profile.destinations.push(draft.rule);
                            state.selected_rule = Some(profile.destinations.len() - 1);
                        }
                    }
                }
            }
            ui.close_dialog("rule-editor");
        } else if rule_cancel {
            state.rule_draft = None;
            ui.close_dialog("rule-editor");
        }

        // ---------------------------------------------------- 删除确认
        if let Some(index) = state.confirm_delete {
            let name = (state.draft.profiles.get(index))
                .map(|profile| profile.name.clone())
                .unwrap_or_default();
            if !ui.is_dialog_open("delete-profile") {
                ui.open_dialog("delete-profile");
            }
            let confirmed = ui
                .alert_dialog("delete-profile", format!("删除档案「{name}」？"))
                .description("档案里的规则会一起删除，且无法撤销。")
                .confirm("删除")
                .danger()
                .confirmed();
            if confirmed {
                state.confirm_delete = None;
                if index < state.draft.profiles.len() {
                    state.draft.profiles.remove(index);
                }
                state.selected_profile = state
                    .selected_profile
                    .min(state.draft.profiles.len().saturating_sub(1));
                state.selected_rule = None;
                state.icon_color_source = None;
            } else if !ui.is_dialog_open("delete-profile") {
                state.confirm_delete = None;
            }
        }

        // ---------------------------------------------------- 表格操作
        match step {
            Step::None => {}
            Step::MoveRule(delta) => {
                let index = state.selected_profile;
                if let (Some(row), Some(profile)) = (
                    state.selected_rule,
                    state.draft.profiles.get_mut(index),
                ) {
                    let target = row as isize + delta;
                    if target >= 0 && (target as usize) < profile.destinations.len() {
                        profile.destinations.swap(row, target as usize);
                        state.selected_rule = Some(target as usize);
                    }
                }
            }
            Step::DeleteRule => {
                let index = state.selected_profile;
                if let (Some(row), Some(profile)) = (
                    state.selected_rule,
                    state.draft.profiles.get_mut(index),
                ) {
                    if row < profile.destinations.len() {
                        profile.destinations.remove(row);
                    }
                }
                state.selected_rule = None;
            }
            Step::Preset(preset_index) => {
                if let Some(preset) = model::PRESETS.get(preset_index) {
                    let index = state.selected_profile;
                    if let Some(profile) = state.draft.profiles.get_mut(index) {
                        profile.destinations.push(Rule {
                            name: preset.name.to_owned(),
                            action: Action::Move,
                            pattern: preset.pattern.to_owned(),
                            target_path: preset.target.to_owned(),
                            ..Rule::default()
                        });
                        state.selected_rule = Some(profile.destinations.len() - 1);
                    }
                }
            }
        }
    }

    // 应用 / 取消放在 `state` 借用结束之后，才能改 `app`。
    if save {
        let config = app.settings.draft.clone();
        app.apply_settings(config);
        ui.close_window();
    } else if cancel {
        ui.close_window();
    }
}

/// 左栏：品牌头、档案列表、新建档案。
fn sidebar(ui: &mut Ui<'_>, state: &mut Settings) {
    let theme = ui.theme();
    ui.container(
        Style::column()
            .w(SIDEBAR_WIDTH)
            .h_fill()
            .p(12)
            .gap(2)
            .bg(theme.muted),
    )
    .children(|ui| {
        ui.container(Style::column().gap(2).px(8).pt(6).pb(10))
            .children(|ui| {
                ui.text("DropLite").text_size(17.0).font_semibold();
                ui.text("把文件拖到悬浮图标上")
                    .text_sm()
                    .text_color(theme.muted_foreground);
            });

        ui.sidebar_label("档案");
        for (index, profile) in state.draft.profiles.iter().enumerate() {
            ui.sidebar_item(&mut state.selected_profile, index, &profile.name)
                .icon(IconName::Folder)
                .badge(profile.destinations.len());
        }

        ui.spacer();
        ui.separator();
        if ui
            .button("新建档案")
            .icon(IconName::Plus)
            .ghost()
            .w_fill()
            .clicked()
        {
            state.name_draft = Some(NameDraft {
                index: None,
                value: "新建档案".into(),
            });
            ui.open_dialog("profile-name");
        }
    });
}

/// 一个档案都没有时的占位。
fn empty_profiles(ui: &mut Ui<'_>) {
    let theme = ui.theme();
    ui.container(
        Style::column()
            .fill()
            .items_center()
            .justify_center()
            .gap(6),
    )
    .children(|ui| {
        ui.text("还没有档案").text_color(theme.muted_foreground);
        ui.text("在左边点「新建档案」")
            .text_sm()
            .text_color(theme.muted_foreground);
    });
}

/// 规则表为空时的占位：直接给一个能点的入口。
fn empty_rules(ui: &mut Ui<'_>, theme: &cpui::Theme, step: &mut Step) {
    ui.container(
        Style::column()
            .w_fill()
            .h_fill()
            .items_center()
            .justify_center()
            .gap(8)
            .rounded(theme.radius_lg)
            .border(1, theme.border)
            .border_dashed(),
    )
    .children(|ui| {
        ui.text("还没有规则").text_color(theme.muted_foreground);
        ui.text("一条规则 = 一类文件 + 一个动作")
            .text_sm()
            .text_color(theme.muted_foreground);
        if ui.button("用常用分类起步").primary().small().clicked() {
            *step = Step::Preset(0);
        }
    });
}

/// 从 CPUI 颜色取 8 位 RGB。
fn rgb(color: Color) -> (u8, u8, u8) {
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    (byte(color.r), byte(color.g), byte(color.b))
}

/// 用色相给新档案挑一个显眼的颜色。
fn hue_color(hue: i32) -> (u8, u8, u8) {
    let hue = (hue % 360) as f32;
    let (saturation, value) = (0.62f32, 0.92f32);
    let section = hue / 60.0;
    let index = section.floor() as i32 % 6;
    let fraction = section - section.floor();
    let value = value * 255.0;
    let minimum = (value * (1.0 - saturation)) as i32;
    let rising = (value * (1.0 - fraction * saturation)) as i32;
    let falling = (value * (1.0 - (1.0 - fraction) * saturation)) as i32;
    let full = value as i32;
    let (red, green, blue) = match index {
        0 => (full, rising, minimum),
        1 => (falling, full, minimum),
        2 => (minimum, full, rising),
        3 => (minimum, falling, full),
        4 => (rising, minimum, full),
        _ => (full, minimum, falling),
    };
    (red as u8, green as u8, blue as u8)
}
