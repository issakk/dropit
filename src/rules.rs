//! 规则引擎：文件掩码匹配、模板变量展开、环境变量展开、按规则分组。

use std::path::{Path, PathBuf};

use crate::clock::{self, DateTime};
use crate::model::Rule;

/// 分号分隔的掩码是否匹配文件名；留空的掩码匹配一切。
///
/// 与旧版一致：逐个 token 用 `*`（任意串）和 `?`（单个字符）匹配，不区分大小写。
pub fn matches_pattern(pattern: &str, name: &str) -> bool {
    // 全是分隔符/空白也算「留空」：这类规则不该变成永远匹配不到的陷阱。
    let tokens: Vec<&str> = pattern
        .split(';')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    tokens.iter().any(|token| wildcard_matches(token, name))
}

/// 单个通配符模式是否匹配文本（不区分大小写）。
pub fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let text: Vec<char> = text.to_lowercase().chars().collect();

    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut resume = 0usize;

    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            resume = t;
            p += 1;
        } else if let Some(index) = star {
            p = index + 1;
            resume += 1;
            t = resume;
        } else {
            return false;
        }
    }

    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// 路径的文件名部分；取不到时返回空串。
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 把文件名拆成「不含扩展名的名字」和「带点的扩展名」，与 .NET 的
/// `GetFileNameWithoutExtension` / `GetExtension` 行为一致。
pub fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(index) if index + 1 < name.len() => (&name[..index], &name[index..]),
        _ => (name, ""),
    }
}

/// 第一条命中的规则及其序号。
pub fn match_rule<'a>(rules: &'a [Rule], file_name: &str) -> Option<(usize, &'a Rule)> {
    rules
        .iter()
        .enumerate()
        .find(|(_, rule)| matches_pattern(&rule.pattern, file_name))
}

/// 展开模板里的 `{name}`、`{ext}`、`{date:格式}`、`{n}`。
///
/// 不是这四个变量之一的花括号内容原样保留（与旧版的正则替换一致）。
pub fn resolve_template(
    template: &str,
    name: Option<&str>,
    ext: Option<&str>,
    index: usize,
    now: DateTime,
) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;

    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                let token = &after[..end];
                match token {
                    "name" => out.push_str(name.unwrap_or_default()),
                    "ext" => out.push_str(ext.unwrap_or_default()),
                    "n" => out.push_str(&index.to_string()),
                    _ => match token.strip_prefix("date:").filter(|format| !format.is_empty()) {
                        Some(format) => out.push_str(&now.format(format)),
                        None => {
                            out.push('{');
                            out.push_str(token);
                            out.push('}');
                        }
                    },
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }

    out.push_str(rest);
    out
}

/// 用当前时间展开模板。
pub fn resolve(template: &str, name: Option<&str>, ext: Option<&str>, index: usize) -> String {
    resolve_template(template, name, ext, index, clock::now())
}

/// 展开 `%NAME%` 形式的环境变量；变量不存在时原样保留（与
/// `Environment.ExpandEnvironmentVariables` 一致）。
pub fn expand_env(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;

    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) if !name.is_empty() => out.push_str(&value),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }

    out.push_str(rest);
    out
}

/// 一批拖入项按命中规则分组的结果。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Grouping {
    /// 没有规则命中、或命中「忽略」的项。
    pub ignored: Vec<PathBuf>,
    /// 命中的规则序号与该项下的路径，按首次出现的顺序排列。
    pub groups: Vec<(usize, Vec<PathBuf>)>,
}

/// 按规则把路径分组；同一规则只出现一次，顺序按首次命中。
pub fn group_by_rule(rules: &[Rule], paths: &[PathBuf]) -> Grouping {
    let mut grouping = Grouping::default();

    for path in paths {
        let name = file_name(path);
        match match_rule(rules, &name) {
            Some((index, rule)) if rule.action != crate::model::Action::Ignore => {
                match grouping.groups.iter_mut().find(|(slot, _)| *slot == index) {
                    Some((_, bucket)) => bucket.push(path.clone()),
                    None => grouping.groups.push((index, vec![path.clone()])),
                }
            }
            _ => grouping.ignored.push(path.clone()),
        }
    }

    grouping
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str) -> Rule {
        Rule {
            pattern: pattern.into(),
            ..Rule::default()
        }
    }

    #[test]
    fn empty_pattern_matches_everything() {
        assert!(matches_pattern("", "anything.txt"));
        assert!(matches_pattern("   ", "anything.txt"));
        assert!(matches_pattern(";;", "anything.txt"));
    }

    #[test]
    fn wildcards_are_case_insensitive() {
        assert!(matches_pattern("*.jpg;*.png", "photo.PNG"));
        assert!(matches_pattern("*.jpg; *.png", "photo.png"));
        assert!(matches_pattern("report-202?.*", "Report-2026.pdf"));
        assert!(!matches_pattern("report-202?.*", "report-26.pdf"));
        assert!(!matches_pattern("*.jpg", "photo.png"));
    }

    #[test]
    fn stars_match_any_prefix_and_suffix() {
        assert!(wildcard_matches("*", ""));
        assert!(wildcard_matches("a*b*c", "aXXbYYc"));
        assert!(wildcard_matches("*.tar.gz", "backup.tar.gz"));
        assert!(!wildcard_matches("a*b*c", "aXXbYY"));
        assert!(wildcard_matches("IMG_*.jpg", "img_0012.jpg"));
    }

    #[test]
    fn extensions_split_like_dotnet() {
        assert_eq!(split_extension("photo.jpg"), ("photo", ".jpg"));
        assert_eq!(split_extension("archive.tar.gz"), ("archive.tar", ".gz"));
        assert_eq!(split_extension("README"), ("README", ""));
        assert_eq!(split_extension("file."), ("file.", ""));
        assert_eq!(split_extension(".gitignore"), ("", ".gitignore"));
    }

    #[test]
    fn templates_expand_known_tokens_only() {
        let now = DateTime {
            year: 2026,
            month: 9,
            day: 27,
            hour: 8,
            minute: 5,
            second: 3,
            millisecond: 0,
        };
        assert_eq!(
            resolve_template("photo_{date:yyyyMMdd}{ext}", Some("photo"), Some(".jpg"), 0, now),
            "photo_20260927.jpg"
        );
        assert_eq!(
            resolve_template("{name}-{n}{ext}", Some("a"), Some(".txt"), 4, now),
            "a-4.txt"
        );
        // 不是已知变量：原样保留。
        assert_eq!(resolve_template("{other}", None, None, 0, now), "{other}");
        assert_eq!(resolve_template("{date:}", None, None, 0, now), "{date:}");
        // 没闭合的花括号也原样保留。
        assert_eq!(resolve_template("{name", Some("a"), None, 0, now), "{name");
    }

    #[test]
    fn environment_variables_expand() {
        let expanded = expand_env(r"%USERPROFILE%\Pictures");
        assert!(!expanded.starts_with('%'), "USERPROFILE 在任何平台都该存在");
        assert!(expanded.ends_with(r"\Pictures"));

        let unknown = r"%DROPLITE_NO_SUCH_VARIABLE%\x";
        assert_eq!(expand_env(unknown), unknown);
        assert_eq!(expand_env("plain"), "plain");
    }

    #[test]
    fn rules_group_in_first_seen_order() {
        let rules = vec![rule("*.jpg"), rule("*.png"), rule("")];
        let paths: Vec<PathBuf> = ["b.png", "a.jpg", "c.png", "d.pdf"]
            .into_iter()
            .map(PathBuf::from)
            .collect();

        let grouping = group_by_rule(&rules, &paths);
        assert_eq!(
            grouping.groups,
            vec![
                (1, vec![PathBuf::from("b.png"), PathBuf::from("c.png")]),
                (0, vec![PathBuf::from("a.jpg")]),
                (2, vec![PathBuf::from("d.pdf")]),
            ]
        );
        assert!(grouping.ignored.is_empty());
    }

    #[test]
    fn ignored_rule_counts_as_ignored() {
        let mut ignore = rule("*");
        ignore.action = crate::model::Action::Ignore;
        let grouping = group_by_rule(&[ignore], &[PathBuf::from("a.txt")]);
        assert_eq!(grouping.ignored, vec![PathBuf::from("a.txt")]);
        assert!(grouping.groups.is_empty());
    }
}
