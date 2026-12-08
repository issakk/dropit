//! 数据模型：档案、规则、动作、冲突策略、常用分类。
//!
//! JSON 结构与旧版（.NET）`config.json` 完全一致：camelCase 字段名，枚举按数字保存，
//! 这样老的配置文件可以原地继续使用。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 一条规则命中的文件要执行的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Action {
    /// 移动到目标文件夹。
    #[default]
    Move,
    /// 复制到目标文件夹，原件保留。
    Copy,
    /// 移入回收站（可还原）。
    Recycle,
    /// 追加进目标文件夹的 ZIP。
    Compress,
    /// 解压到目标文件夹。
    Extract,
    /// 按模板重命名。
    Rename,
    /// 用系统默认程序打开。
    Open,
    /// 不做任何处理。
    Ignore,
}

impl Action {
    /// 按枚举顺序排列的全部动作，顺序与配置文件里的数字一致。
    pub const ALL: [Action; 8] = [
        Action::Move,
        Action::Copy,
        Action::Recycle,
        Action::Compress,
        Action::Extract,
        Action::Rename,
        Action::Open,
        Action::Ignore,
    ];

    /// 配置文件里保存的数字。
    pub fn code(self) -> u8 {
        match self {
            Action::Move => 0,
            Action::Copy => 1,
            Action::Recycle => 2,
            Action::Compress => 3,
            Action::Extract => 4,
            Action::Rename => 5,
            Action::Open => 6,
            Action::Ignore => 7,
        }
    }

    /// 从配置文件的数字还原；未知数字按「移动」处理。
    pub fn from_code(code: u8) -> Action {
        match code {
            1 => Action::Copy,
            2 => Action::Recycle,
            3 => Action::Compress,
            4 => Action::Extract,
            5 => Action::Rename,
            6 => Action::Open,
            7 => Action::Ignore,
            _ => Action::Move,
        }
    }

    /// 列表、气泡与拖入预览共用的短标签。
    pub fn label(self) -> &'static str {
        match self {
            Action::Move => "移动",
            Action::Copy => "复制",
            Action::Recycle => "回收",
            Action::Compress => "压缩",
            Action::Extract => "解压",
            Action::Rename => "重命名",
            Action::Open => "打开",
            Action::Ignore => "忽略",
        }
    }

    /// 规则编辑器里的完整名称。
    pub fn title(self) -> &'static str {
        match self {
            Action::Move => "移动",
            Action::Copy => "复制",
            Action::Recycle => "移入回收站",
            Action::Compress => "压缩为 ZIP",
            Action::Extract => "解压 ZIP",
            Action::Rename => "重命名",
            Action::Open => "打开",
            Action::Ignore => "忽略",
        }
    }

    /// 规则编辑器底部的说明。
    pub fn hint(self) -> &'static str {
        match self {
            Action::Move => "把匹配的文件/文件夹移动到目标文件夹。",
            Action::Copy => "把匹配项复制到目标文件夹，原件保留。",
            Action::Recycle => "把匹配项移入回收站，可随时还原。",
            Action::Compress => {
                "把匹配项追加进目标文件夹里的 ZIP。ZIP 名支持变量 {date:yyyy-MM-dd}、{n}；\
                 「目标已存在时」策略同样作用于压缩包内的同名条目。"
            }
            Action::Extract => "把匹配的 ZIP 解压到目标文件夹。",
            Action::Rename => {
                "按模板重命名，此处的「目标文件夹」字段作为模板使用。\
                 变量：{name}、{ext}、{date:yyyyMMdd}、{n}。"
            }
            Action::Open => "用系统默认程序打开匹配项。",
            Action::Ignore => "不做任何处理，适合作为最后的兜底规则。",
        }
    }

    /// 该动作是否要用到「目标文件夹」字段。
    pub fn needs_target(self) -> bool {
        matches!(
            self,
            Action::Move | Action::Copy | Action::Compress | Action::Extract | Action::Rename
        )
    }
}

impl From<Action> for u8 {
    fn from(action: Action) -> u8 {
        action.code()
    }
}

impl TryFrom<u8> for Action {
    type Error = std::convert::Infallible;

    fn try_from(code: u8) -> Result<Action, Self::Error> {
        Ok(Action::from_code(code))
    }
}

/// 目标处已有同名文件/文件夹时的处理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Conflict {
    /// `name (2).ext` 这样换个名字。
    #[default]
    AutoRename,
    /// 覆盖已有的。
    Overwrite,
    /// 跳过这一项。
    Skip,
}

impl Conflict {
    /// 全部策略，顺序与配置文件里的数字一致。
    pub const ALL: [Conflict; 3] = [Conflict::AutoRename, Conflict::Overwrite, Conflict::Skip];

    /// 配置文件里保存的数字。
    pub fn code(self) -> u8 {
        match self {
            Conflict::AutoRename => 0,
            Conflict::Overwrite => 1,
            Conflict::Skip => 2,
        }
    }

    /// 从配置文件的数字还原；未知数字按「自动重命名」处理。
    pub fn from_code(code: u8) -> Conflict {
        match code {
            1 => Conflict::Overwrite,
            2 => Conflict::Skip,
            _ => Conflict::AutoRename,
        }
    }

    /// 下拉框与预览里的名称。
    pub fn label(self) -> &'static str {
        match self {
            Conflict::AutoRename => "自动重命名",
            Conflict::Overwrite => "覆盖",
            Conflict::Skip => "跳过",
        }
    }
}

impl From<Conflict> for u8 {
    fn from(conflict: Conflict) -> u8 {
        conflict.code()
    }
}

impl TryFrom<u8> for Conflict {
    type Error = std::convert::Infallible;

    fn try_from(code: u8) -> Result<Conflict, Self::Error> {
        Ok(Conflict::from_code(code))
    }
}

mod action_code {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Action;

    pub fn serialize<S: Serializer>(value: &Action, serializer: S) -> Result<S::Ok, S::Error> {
        value.code().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Action, D::Error> {
        let code = Option::<u64>::deserialize(deserializer)?;
        Ok(code
            .map(|code| Action::from_code(code as u8))
            .unwrap_or_default())
    }
}

mod conflict_code {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Conflict;

    pub fn serialize<S: Serializer>(value: &Conflict, serializer: S) -> Result<S::Ok, S::Error> {
        value.code().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Conflict, D::Error> {
        let code = Option::<u64>::deserialize(deserializer)?;
        Ok(code
            .map(|code| Conflict::from_code(code as u8))
            .unwrap_or_default())
    }
}

/// 一条规则：文件掩码 + 动作 + 目标。同一档案内自上而下匹配，第一条命中生效。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rule {
    /// 规则名称，显示在列表、气泡与拖入预览里。
    pub name: String,
    /// 命中后执行的动作。
    #[serde(with = "action_code")]
    pub action: Action,
    /// 分号分隔的通配符，例如 `*.jpg;*.png`；留空匹配一切。
    pub pattern: String,
    /// 目标文件夹；动作为「重命名」时是命名模板。支持 `%VAR%` 环境变量，
    /// 也支持相对路径——相对拖入项所在文件夹，例如 `picture`。
    pub target_path: String,
    /// 动作为「压缩」时的 ZIP 文件名模板。
    pub zip_name: String,
    /// 目标已存在时的策略。
    #[serde(with = "conflict_code")]
    pub conflict: Conflict,
}

impl Default for Rule {
    fn default() -> Rule {
        Rule {
            name: "新规则".into(),
            action: Action::Move,
            pattern: String::new(),
            target_path: String::new(),
            zip_name: String::new(),
            conflict: Conflict::AutoRename,
        }
    }
}

impl Rule {
    /// 列表里显示的掩码：留空写作 `*`。
    pub fn pattern_label(&self) -> &str {
        if self.pattern.trim().is_empty() {
            "*"
        } else {
            &self.pattern
        }
    }

    /// 列表里显示的目标：留空写作 `—`。
    pub fn target_label(&self) -> &str {
        if self.target_path.trim().is_empty() {
            "—"
        } else {
            &self.target_path
        }
    }
}

/// 一个档案拥有一个悬浮图标和自已的规则集。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    /// 稳定的标识，用来对应悬浮窗与配置项。
    pub id: String,
    /// 档案名称。
    pub name: String,
    /// 图标颜色，0xAARRGGBB。旧版用有符号 int，这里用 i64 兼容。
    pub icon_color_argb: i64,
    /// 悬浮图标位置（屏幕逻辑像素）。
    pub x: i32,
    /// 悬浮图标位置（屏幕逻辑像素）。
    pub y: i32,
    /// 是否显示悬浮图标。
    pub show_icon: bool,
    /// 规则列表，自上而下匹配。
    pub destinations: Vec<Rule>,
}

/// 默认图标颜色：#4A90D9。
pub const DEFAULT_ICON_COLOR: i64 = 0xFF4A_90D9;

impl Default for Profile {
    fn default() -> Profile {
        Profile {
            id: new_id(),
            name: "档案".into(),
            icon_color_argb: DEFAULT_ICON_COLOR,
            x: 120,
            y: 120,
            show_icon: true,
            destinations: Vec::new(),
        }
    }
}

impl Profile {
    /// 图标颜色的 RGB 分量。
    pub fn icon_rgb(&self) -> (u8, u8, u8) {
        let argb = self.icon_color_argb as u32;
        (
            (argb >> 16) as u8,
            (argb >> 8) as u8,
            argb as u8,
        )
    }

    /// 设置图标颜色（保留不透明）。
    pub fn set_icon_rgb(&mut self, red: u8, green: u8, blue: u8) {
        self.icon_color_argb =
            i64::from(0xFF00_0000u32 | (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue));
    }
}

/// 全部配置，对应 `%APPDATA%\DropLite\config.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// 全部档案。
    pub profiles: Vec<Profile>,
    /// 开机自启（HKCU Run）。
    pub start_with_windows: bool,
    /// 处理完成后是否弹气泡。
    pub show_notifications: bool,
    /// 悬浮图标边长（32–160 逻辑像素）。
    pub icon_size: i32,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            profiles: Vec::new(),
            start_with_windows: false,
            show_notifications: true,
            icon_size: 56,
        }
    }
}

/// 图标边长的最小值。
pub const ICON_SIZE_MIN: i32 = 32;

/// 图标边长的最大值。
pub const ICON_SIZE_MAX: i32 = 160;

impl Config {
    /// 夹在 32–160 之间的图标边长。
    pub fn icon_size(&self) -> i32 {
        self.icon_size.clamp(ICON_SIZE_MIN, ICON_SIZE_MAX)
    }

    /// 按 id 找档案。
    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// 按 id 找档案（可改）。
    pub fn profile_mut(&mut self, id: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|profile| profile.id == id)
    }
}

/// 屏幕工作区（不含任务栏），逻辑像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    /// 左边。
    pub left: i32,
    /// 上边。
    pub top: i32,
    /// 右边。
    pub right: i32,
    /// 下边。
    pub bottom: i32,
}

impl Default for WorkArea {
    fn default() -> WorkArea {
        WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

impl WorkArea {
    /// 宽度。
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// 高度。
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// 首次运行生成的配置：一个 Main 档案，带两条示例规则。
pub fn first_run_config(work_area: WorkArea) -> Config {
    let config = Config::default();
    let size = config.icon_size();
    let user = std::env::var("USERPROFILE").unwrap_or_default();
    let pictures = join(&user, &["Pictures", "Collected"]);
    let documents = join(&user, &["Documents", "Collected"]);

    let profile = Profile {
        name: "Main".into(),
        icon_color_argb: DEFAULT_ICON_COLOR,
        x: work_area.right - size - 40,
        y: work_area.top + 80,
        destinations: vec![
            Rule {
                name: "收集图片".into(),
                action: Action::Move,
                pattern: "*.jpg;*.jpeg;*.png;*.gif;*.bmp;*.webp".into(),
                target_path: pictures,
                ..Rule::default()
            },
            Rule {
                name: "收集文档".into(),
                action: Action::Move,
                pattern: "*.pdf;*.docx;*.doc;*.xlsx;*.pptx;*.txt".into(),
                target_path: documents,
                ..Rule::default()
            },
        ],
        ..Profile::default()
    };

    Config {
        profiles: vec![profile],
        ..config
    }
}

fn join(base: &str, parts: &[&str]) -> String {
    let mut path = base.to_owned();
    for part in parts {
        if !path.is_empty() && !path.ends_with('\\') && !path.ends_with('/') {
            path.push('\\');
        }
        path.push_str(part);
    }
    path
}

/// 内置的常用文件分类掩码，可在设置里一键生成规则。
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    /// 分类名称。
    pub name: &'static str,
    /// 文件掩码。
    pub pattern: &'static str,
    /// 默认目标文件夹。
    pub target: &'static str,
}

/// 12 个常用分类。
pub const PRESETS: [Preset; 12] = [
    Preset {
        name: "图片",
        pattern: "*.jpg;*.jpeg;*.png;*.gif;*.bmp;*.webp;*.tif;*.tiff;*.svg;*.heic;*.ico;*.raw;*.cr2;*.nef",
        target: "%USERPROFILE%\\Pictures\\图片",
    },
    Preset {
        name: "视频",
        pattern: "*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.flv;*.webm;*.m4v;*.mpg;*.mpeg;*.ts;*.rmvb",
        target: "%USERPROFILE%\\Videos\\视频",
    },
    Preset {
        name: "音频",
        pattern: "*.mp3;*.flac;*.wav;*.aac;*.ogg;*.m4a;*.wma;*.ape;*.opus;*.mid",
        target: "%USERPROFILE%\\Music\\音乐",
    },
    Preset {
        name: "文档",
        pattern: "*.pdf;*.doc;*.docx;*.xls;*.xlsx;*.ppt;*.pptx;*.txt;*.md;*.rtf;*.csv;*.wps;*.et;*.dps",
        target: "%USERPROFILE%\\Documents\\文档",
    },
    Preset {
        name: "压缩包",
        pattern: "*.zip;*.rar;*.7z;*.tar;*.gz;*.bz2;*.xz;*.cab",
        target: "%USERPROFILE%\\Documents\\压缩包",
    },
    Preset {
        name: "光盘镜像",
        pattern: "*.iso;*.img;*.vhd;*.vhdx;*.mds;*.nrg",
        target: "%USERPROFILE%\\Documents\\光盘镜像",
    },
    Preset {
        name: "电子书",
        pattern: "*.epub;*.mobi;*.azw3;*.azw;*.fb2;*.djvu;*.caj",
        target: "%USERPROFILE%\\Documents\\电子书",
    },
    Preset {
        name: "安装包",
        pattern: "*.exe;*.msi;*.msix;*.appx;*.apk",
        target: "%USERPROFILE%\\Downloads\\安装包",
    },
    Preset {
        name: "字体",
        pattern: "*.ttf;*.otf;*.fon;*.woff;*.woff2",
        target: "%USERPROFILE%\\Documents\\字体",
    },
    Preset {
        name: "代码与脚本",
        pattern: "*.cs;*.py;*.js;*.ts;*.jsx;*.tsx;*.vue;*.java;*.c;*.cpp;*.h;*.go;*.rs;*.php;*.html;*.css;*.json;*.xml;*.yml;*.yaml;*.sql;*.sh;*.ps1;*.bat;*.cmd",
        target: "%USERPROFILE%\\Documents\\代码",
    },
    Preset {
        name: "设计源文件",
        pattern: "*.psd;*.ai;*.cdr;*.xd;*.fig;*.sketch;*.indd;*.dwg;*.dxf",
        target: "%USERPROFILE%\\Documents\\设计文件",
    },
    Preset {
        name: "种子文件",
        pattern: "*.torrent",
        target: "%USERPROFILE%\\Downloads\\种子",
    },
];

/// 生成一个 32 位十六进制的随机 id（与旧版 `Guid.NewGuid().ToString("N")` 的用途一致）。
pub fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or_default();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state = nanos
        ^ (u64::from(std::process::id()) << 32)
        ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut next = || {
        // SplitMix64
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    format!("{:016x}{:016x}", next(), next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_codes_round_trip() {
        for (code, action) in Action::ALL.into_iter().enumerate() {
            assert_eq!(action.code() as usize, code);
            assert_eq!(Action::from_code(code as u8), action);
        }
        assert_eq!(Action::from_code(99), Action::Move);
    }

    #[test]
    fn conflict_codes_round_trip() {
        for (code, conflict) in Conflict::ALL.into_iter().enumerate() {
            assert_eq!(conflict.code() as usize, code);
            assert_eq!(Conflict::from_code(code as u8), conflict);
        }
        assert_eq!(Conflict::from_code(9), Conflict::AutoRename);
    }

    #[test]
    fn config_json_matches_the_old_schema() {
        let json = r#"{
          "profiles": [
            {
              "id": "abc",
              "name": "Main",
              "iconColorArgb": -11890471,
              "x": 100,
              "y": 200,
              "showIcon": true,
              "destinations": [
                {
                  "name": "收集图片",
                  "action": 3,
                  "pattern": "*.png",
                  "targetPath": "D:\\pics",
                  "zipName": "",
                  "conflict": 2
                }
              ]
            }
          ],
          "startWithWindows": true,
          "showNotifications": false,
          "iconSize": 72
        }"#;

        let config: Config = serde_json::from_str(json).expect("旧版配置应当能读出");
        assert!(config.start_with_windows);
        assert!(!config.show_notifications);
        assert_eq!(config.icon_size, 72);
        assert_eq!(config.profiles[0].icon_rgb(), (0x4A, 0x90, 0xD9));
        assert_eq!(config.profiles[0].destinations[0].action, Action::Compress);
        assert_eq!(config.profiles[0].destinations[0].conflict, Conflict::Skip);
        assert_eq!(config.profiles[0].destinations[0].target_path, "D:\\pics");

        let written = serde_json::to_value(&config).expect("应当能写回");
        assert_eq!(written["profiles"][0]["destinations"][0]["action"], 3);
        assert_eq!(written["profiles"][0]["destinations"][0]["conflict"], 2);
        // .NET 把 0xFF4A90D9 写成有符号 int，读进来什么样就原样写回去。
        assert_eq!(written["profiles"][0]["iconColorArgb"], -11_890_471);
    }

    #[test]
    fn partial_config_falls_back_to_defaults() {
        let config: Config = serde_json::from_str(r#"{ "iconSize": 10 }"#).expect("应当能读出");
        assert_eq!(config.profiles.len(), 0);
        assert!(config.show_notifications);
        assert_eq!(config.icon_size(), 32);
    }

    #[test]
    fn first_run_profile_sits_in_the_work_area() {
        let area = WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let config = first_run_config(area);
        assert_eq!(config.profiles.len(), 1);
        let profile = &config.profiles[0];
        assert_eq!(profile.name, "Main");
        assert_eq!(profile.x, 1920 - 56 - 40);
        assert_eq!(profile.y, 80);
        assert_eq!(profile.destinations.len(), 2);
        assert_eq!(profile.destinations[0].action, Action::Move);
    }

    #[test]
    fn ids_are_unique_and_32_hex_chars() {
        let first = new_id();
        let second = new_id();
        assert_ne!(first, second);
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
