//! 处理引擎：把一批拖入项按命中的规则执行，并统计结果。
//!
//! 与旧版行为一致：
//! - 按规则分组，组内并行（压缩与回收站除外：压缩写同一个 ZIP，回收站整批一次 Shell 调用）；
//! - 同名冲突策略（自动重命名 / 覆盖 / 跳过）对普通动作与 ZIP 条目都生效；
//! - 解压带 zip-slip 防护，越界条目跳过并记日志；
//! - 单个文件失败不拖垮整批，错误按「文件名: 原因」收集。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::model::{Action, Conflict, Profile, Rule};
use crate::{platform, rules};

/// 并行撞名时最多换几次候选名。
const MAX_ATTEMPTS: usize = 8;

/// 一次拖放的处理统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessResult {
    /// 已移动。
    pub moved: usize,
    /// 已复制。
    pub copied: usize,
    /// 已回收。
    pub recycled: usize,
    /// 已压缩（按拖入项计数）。
    pub compressed: usize,
    /// 已解压（按解出的文件计数）。
    pub extracted: usize,
    /// 已重命名。
    pub renamed: usize,
    /// 已打开。
    pub opened: usize,
    /// 已忽略。
    pub ignored: usize,
    /// 跳过（规则跳过、目标已存在、zip-slip 等）。
    pub skipped: usize,
    /// 失败。
    pub failed: usize,
    /// 失败原因。
    pub errors: Vec<String>,
    /// 本批次涉及的目标位置。
    pub targets: Vec<String>,
}

impl ProcessResult {
    /// 气泡里的一句摘要。
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut add = |count: usize, label: &str| {
            if count > 0 {
                parts.push(format!("{label} {count}"));
            }
        };
        add(self.moved, "已移动");
        add(self.copied, "已复制");
        add(self.compressed, "已压缩");
        add(self.extracted, "已解压");
        add(self.renamed, "已重命名");
        add(self.recycled, "已回收");
        add(self.opened, "已打开");
        add(self.skipped, "跳过");
        add(self.ignored, "已忽略");
        add(self.failed, "失败");

        if parts.is_empty() {
            "没有可处理的文件".into()
        } else {
            parts.join("，")
        }
    }

    /// 目标位置的人读摘要：最多列两处，多则折叠。
    pub fn target_summary(&self) -> String {
        match self.targets.len() {
            0 => String::new(),
            1 => self.targets[0].clone(),
            2 => format!("{}、{}", self.targets[0], self.targets[1]),
            count => format!("{}、{} 等 {count} 处", self.targets[0], self.targets[1]),
        }
    }

    /// 有没有出错。
    pub fn has_errors(&self) -> bool {
        self.failed > 0
    }

    fn note_target(&mut self, target: &Path) {
        let display = target.display().to_string();
        if !self.targets.contains(&display) {
            self.targets.push(display);
        }
    }
}

/// 单项处理的结局：跳过与失败分开统计。
#[derive(Debug)]
enum ItemError {
    /// 按策略跳过，不算错误。
    Skip(String),
    /// 真的失败了。
    Fail(String),
}

impl ItemError {
    fn skip(message: impl Into<String>) -> ItemError {
        ItemError::Skip(message.into())
    }

    fn fail(message: impl Into<String>) -> ItemError {
        ItemError::Fail(message.into())
    }
}

/// 移动 / 复制的落点：目标文件夹用于气泡摘要，完整路径用于日志。
struct Placed {
    /// 目标文件夹本身。
    dir: PathBuf,
    /// 文件/文件夹的实际落点（可能与文件名不同，如同名自动改名）。
    dest: PathBuf,
}

/// 处理成功后的分类，用来累加统计与记日志。
enum Done {
    Moved(Placed),
    Copied(Placed),
    Renamed(PathBuf),
    Opened,
    Extracted,
    Nothing,
}

/// 不做任何事的日志回调。
fn quiet(_: &str) {}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 处理一批路径；`log` 收到每条明细，用来写日志或调试。
pub fn process(profile: &Profile, paths: &[PathBuf], log: &(dyn Fn(&str) + Sync)) -> ProcessResult {
    let result = Mutex::new(ProcessResult::default());
    let grouping = rules::group_by_rule(&profile.destinations, paths);

    if !grouping.ignored.is_empty() {
        lock(&result).ignored += grouping.ignored.len();
        for path in &grouping.ignored {
            log(&format!("ignored: {}", path.display()));
        }
    }

    for (rule_index, items) in &grouping.groups {
        let rule = &profile.destinations[*rule_index];
        run_group(rule, items, &result, log);
    }

    result
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn run_group(
    rule: &Rule,
    items: &[PathBuf],
    result: &Mutex<ProcessResult>,
    log: &(dyn Fn(&str) + Sync),
) {
    match rule.action {
        Action::Compress => {
            // 整批写同一个 ZIP，条目按顺序追加，不能并行。
            if let Err(error) = compress_items(rule, items, result, log) {
                let mut guard = lock(result);
                guard.failed += items.len();
                guard.errors.push(format!("{}: {error}", rule.name));
                drop(guard);
                log(&format!("error in '{}': {error}", rule.name));
            }
        }
        Action::Recycle => recycle_items(items, result, log),
        _ => for_each(items, &|index, item| {
            match perform(rule, item, index, result, log) {
                Ok(outcome) => record_done(result, item, outcome, log),
                Err(error) => record_item_error(result, item, error, log),
            }
        }),
    }
}

fn perform(
    rule: &Rule,
    item: &Path,
    index: usize,
    result: &Mutex<ProcessResult>,
    log: &(dyn Fn(&str) + Sync),
) -> Result<Done, ItemError> {
    match rule.action {
        Action::Move => move_one(rule, item).map(Done::Moved),
        Action::Copy => copy_one(rule, item, result, log).map(Done::Copied),
        Action::Rename => rename_one(rule, item, index).map(Done::Renamed),
        Action::Open => open_one(item).map(|()| Done::Opened),
        Action::Extract => extract_one(rule, item, result, log).map(|()| Done::Extracted),
        Action::Recycle | Action::Compress | Action::Ignore => Ok(Done::Nothing),
    }
}

fn record_done(
    result: &Mutex<ProcessResult>,
    item: &Path,
    outcome: Done,
    log: &(dyn Fn(&str) + Sync),
) {
    match outcome {
        Done::Moved(placed) => {
            let mut guard = lock(result);
            guard.moved += 1;
            guard.note_target(&placed.dir);
            drop(guard);
            log(&format!(
                "moved: {} -> {}",
                item.display(),
                placed.dest.display()
            ));
        }
        Done::Copied(placed) => {
            let mut guard = lock(result);
            guard.copied += 1;
            guard.note_target(&placed.dir);
            drop(guard);
            log(&format!(
                "copied: {} -> {}",
                item.display(),
                placed.dest.display()
            ));
        }
        Done::Renamed(destination) => {
            lock(result).renamed += 1;
            log(&format!(
                "renamed: {} -> {}",
                item.display(),
                destination.display()
            ));
        }
        Done::Opened => {
            lock(result).opened += 1;
            log(&format!("opened: {}", item.display()));
        }
        // 解压的每个落点已经在 `extract_one` 里逐条记了。
        Done::Extracted => {}
        Done::Nothing => {}
    }
}

fn record_item_error(
    result: &Mutex<ProcessResult>,
    item: &Path,
    error: ItemError,
    log: &(dyn Fn(&str) + Sync),
) {
    match error {
        ItemError::Skip(message) => {
            lock(result).skipped += 1;
            log(&format!("skipped: {} ({message})", item.display()));
        }
        ItemError::Fail(message) => {
            let mut guard = lock(result);
            guard.failed += 1;
            guard
                .errors
                .push(format!("{}: {message}", rules::file_name(item)));
            drop(guard);
            log(&format!("failed: {} ({message})", item.display()));
        }
    }
}

// ---------------------------------------------------------------- 并行

/// 把 `items` 分给若干线程处理，顺序无关。
fn for_each(items: &[PathBuf], each: &(dyn Fn(usize, &Path) + Sync)) {
    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .clamp(1, 16)
        .min(items.len().max(1));

    if workers <= 1 || items.len() <= 1 {
        for (index, item) in items.iter().enumerate() {
            each(index, item);
        }
        return;
    }

    let cursor = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let index = cursor.fetch_add(1, Ordering::Relaxed);
                if index >= items.len() {
                    break;
                }
                each(index, &items[index]);
            });
        }
    });
}

// ---------------------------------------------------------------- 动作

fn move_one(rule: &Rule, src: &Path) -> Result<Placed, ItemError> {
    let target_dir = required_target(rule, src)?;
    fs::create_dir_all(&target_dir).map_err(|error| fs_error(&target_dir, error))?;

    let candidate = target_dir.join(rules::file_name(src));
    let destination = resolve_conflict(&candidate, rule.conflict)?;

    if src.is_dir() {
        move_dir(src, &destination, rule.conflict)?;
    } else {
        move_file_with_retry(src, &destination, rule.conflict)?;
    }
    Ok(Placed {
        dir: target_dir,
        dest: destination,
    })
}

fn copy_one(
    rule: &Rule,
    src: &Path,
    result: &Mutex<ProcessResult>,
    log: &(dyn Fn(&str) + Sync),
) -> Result<Placed, ItemError> {
    let target_dir = required_target(rule, src)?;
    fs::create_dir_all(&target_dir).map_err(|error| fs_error(&target_dir, error))?;

    let candidate = target_dir.join(rules::file_name(src));
    let destination = resolve_conflict(&candidate, rule.conflict)?;

    if src.is_dir() {
        copy_dir_core(src, &destination, rule.conflict, Some(result), log)?;
    } else {
        copy_file_with_retry(src, &destination, rule.conflict)?;
    }
    Ok(Placed {
        dir: target_dir,
        dest: destination,
    })
}

fn rename_one(rule: &Rule, src: &Path, index: usize) -> Result<PathBuf, ItemError> {
    let template = {
        let raw = rule.target_path.trim();
        if raw.is_empty() {
            "{name} (renamed){ext}".to_owned()
        } else {
            raw.to_owned()
        }
    };

    let name = rules::file_name(src);
    let (stem, extension) = rules::split_extension(&name);
    let new_name = rules::resolve(&template, Some(stem), Some(extension), index);
    let parent = src
        .parent()
        .ok_or_else(|| ItemError::fail("无法确定所在文件夹"))?;

    let destination = resolve_conflict(&parent.join(new_name), rule.conflict)?;
    if src.is_dir() {
        move_dir(src, &destination, rule.conflict)?;
    } else {
        move_file_with_retry(src, &destination, rule.conflict)?;
    }
    Ok(destination)
}

fn open_one(item: &Path) -> Result<(), ItemError> {
    if platform::open_path(item) {
        Ok(())
    } else {
        Err(ItemError::fail("系统无法打开该项"))
    }
}

fn recycle_items(
    items: &[PathBuf],
    result: &Mutex<ProcessResult>,
    log: &(dyn Fn(&str) + Sync),
) {
    let existing: Vec<&PathBuf> = items.iter().filter(|item| item.exists()).collect();
    let missing = items.len() - existing.len();
    if missing > 0 {
        lock(result).skipped += missing;
    }
    if existing.is_empty() {
        return;
    }

    let paths: Vec<&Path> = existing.iter().map(|item| item.as_path()).collect();
    if !platform::recycle(&paths) {
        let mut guard = lock(result);
        guard.failed += existing.len();
        guard.errors.push("回收站操作失败".into());
        return;
    }

    lock(result).recycled += existing.len();
    for item in existing {
        log(&format!("recycled: {}", item.display()));
    }
}

// ---------------------------------------------------------------- 解压

fn extract_one(
    rule: &Rule,
    item: &Path,
    result: &Mutex<ProcessResult>,
    log: &(dyn Fn(&str) + Sync),
) -> Result<(), ItemError> {
    if !item.is_file() {
        return Err(ItemError::skip("压缩包不存在"));
    }

    let raw = rule.target_path.trim();
    let base = if raw.is_empty() {
        let parent = item
            .parent()
            .ok_or_else(|| ItemError::fail("无法确定所在文件夹"))?;
        let name = rules::file_name(item);
        let (stem, _) = rules::split_extension(&name);
        parent.join(stem)
    } else {
        resolve_target(raw, item)
    };
    let base = resolve_conflict(&base, rule.conflict)?;
    fs::create_dir_all(&base).map_err(|error| fs_error(&base, error))?;

    // 解压目录已经建好，可以拿规范化后的绝对路径做越界判断。
    let root = fs::canonicalize(&base).unwrap_or_else(|_| base.clone());

    let file = File::open(item).map_err(|error| fs_error(item, error))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| ItemError::fail(error.to_string()))?;
    let mut extracted = 0usize;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| ItemError::fail(error.to_string()))?;
        let name = entry.name().to_owned();
        let is_directory = entry.is_dir() || name.ends_with('/') || name.ends_with('\\');

        let Some(target) = safe_target(&root, &name) else {
            lock(result).skipped += 1;
            log(&format!("zip-slip blocked: {name}"));
            continue;
        };

        if is_directory {
            let _ = fs::create_dir_all(&target);
            continue;
        }

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| fs_error(parent, error))?;
        }

        let destination = if target.exists() {
            match rule.conflict {
                Conflict::Skip => {
                    lock(result).skipped += 1;
                    continue;
                }
                Conflict::Overwrite => target.clone(),
                Conflict::AutoRename => next_available(&target),
            }
        } else {
            target
        };

        let mut output = File::create(&destination).map_err(|error| fs_error(&destination, error))?;
        io::copy(&mut entry, &mut output).map_err(|error| fs_error(&destination, error))?;
        log(&format!(
            "extracted: {} -> {}",
            item.display(),
            destination.display()
        ));
        extracted += 1;
    }

    let mut guard = lock(result);
    guard.extracted += extracted;
    guard.note_target(&base);
    Ok(())
}

/// 在 `root` 内解析条目名；越界（绝对路径、`..` 爬出根目录）时返回 `None`。
fn safe_target(root: &Path, name: &str) -> Option<PathBuf> {
    let relative = Path::new(name);
    if relative.is_absolute() {
        return None;
    }
    let joined = normalize(&root.join(relative));
    joined.starts_with(root).then_some(joined)
}

/// 消解 `.` 与 `..`，不做文件系统访问。
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

// ---------------------------------------------------------------- 压缩

/// 待写入 ZIP 的一个条目。
struct PendingEntry {
    name: String,
    source: PathBuf,
}

fn compress_items(
    rule: &Rule,
    items: &[PathBuf],
    result: &Mutex<ProcessResult>,
    log: &(dyn Fn(&str) + Sync),
) -> Result<(), String> {
    let raw = rule.target_path.trim();
    let target_dir = if raw.is_empty() {
        items
            .iter()
            .find_map(|item| item.parent().map(Path::to_path_buf))
            .ok_or_else(|| "无法确定目标文件夹".to_owned())?
    } else {
        batch_target(raw, items)?
    };
    fs::create_dir_all(&target_dir).map_err(|error| fs_error_message(&target_dir, error))?;

    let zip_name = {
        let raw = rule.zip_name.trim();
        let template = if raw.is_empty() {
            "Archive {date:yyyy-MM-dd}"
        } else {
            raw
        };
        let name = rules::resolve(template, None, None, 0);
        if name.to_lowercase().ends_with(".zip") {
            name
        } else {
            format!("{name}.zip")
        }
    };
    let zip_path = target_dir.join(&zip_name);

    let mut pending: Vec<PendingEntry> = Vec::new();
    let mut packed = 0usize;
    for item in items {
        if item.is_file() {
            pending.push(PendingEntry {
                name: rules::file_name(item),
                source: item.clone(),
            });
            packed += 1;
        } else if item.is_dir() {
            let root = rules::file_name(item);
            for file in walk_files(item) {
                let relative = file
                    .strip_prefix(item)
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .replace('\\', "/");
                pending.push(PendingEntry {
                    name: format!("{root}/{relative}"),
                    source: file,
                });
            }
            packed += 1;
        } else {
            lock(result).skipped += 1;
        }
    }

    // 旧包里的条目名，用来决定覆盖 / 跳过 / 改名。
    let mut names: HashSet<String> = HashSet::new();
    if zip_path.is_file() {
        let file = File::open(&zip_path).map_err(|error| fs_error_message(&zip_path, error))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
        for index in 0..archive.len() {
            let entry = archive.by_index(index).map_err(|error| error.to_string())?;
            if !entry.is_dir() {
                names.insert(entry.name().to_owned());
            }
        }
    }

    let mut skip_old: HashSet<String> = HashSet::new();
    let mut to_add: Vec<PendingEntry> = Vec::new();
    for entry in pending {
        if !names.contains(&entry.name) {
            names.insert(entry.name.clone());
            to_add.push(entry);
            continue;
        }

        match rule.conflict {
            Conflict::Overwrite => {
                // 旧条目不再复制，同名新条目排在后面写入。
                skip_old.insert(entry.name.clone());
                to_add.retain(|existing| existing.name != entry.name);
                to_add.push(entry);
            }
            Conflict::Skip => {
                lock(result).skipped += 1;
                log(&format!("zip entry exists, skipped: {}", entry.name));
            }
            Conflict::AutoRename => {
                let renamed = next_entry_name(&names, &entry.name);
                names.insert(renamed.clone());
                to_add.push(PendingEntry {
                    name: renamed,
                    source: entry.source,
                });
            }
        }
    }

    let temp_path = {
        let mut name = zip_path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(".tmp");
        zip_path.with_file_name(name)
    };

    let write = || -> Result<(), String> {
        let temp = File::create(&temp_path).map_err(|error| fs_error_message(&temp_path, error))?;
        let mut writer = zip::ZipWriter::new(temp);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        if zip_path.is_file() {
            let file =
                File::open(&zip_path).map_err(|error| fs_error_message(&zip_path, error))?;
            let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index).map_err(|error| error.to_string())?;
                if entry.is_dir() {
                    continue;
                }
                let name = entry.name().to_owned();
                if skip_old.contains(&name) {
                    continue;
                }
                writer
                    .start_file(name, options)
                    .map_err(|error| error.to_string())?;
                io::copy(&mut entry, &mut writer).map_err(|error| error.to_string())?;
            }
        }

        for entry in &to_add {
            writer
                .start_file(entry.name.clone(), options)
                .map_err(|error| error.to_string())?;
            let mut source =
                File::open(&entry.source).map_err(|error| fs_error_message(&entry.source, error))?;
            io::copy(&mut source, &mut writer).map_err(|error| error.to_string())?;
        }

        writer.finish().map_err(|error| error.to_string())?;
        Ok(())
    };

    if let Err(error) = write() {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    if let Err(error) = fs::rename(&temp_path, &zip_path) {
        // 目标可能被占用或被设为只读：删掉再改名。
        if zip_path.exists() {
            fs::remove_file(&zip_path).map_err(|remove| fs_error_message(&zip_path, remove))?;
        }
        fs::rename(&temp_path, &zip_path).map_err(|_| fs_error_message(&zip_path, error))?;
    }

    let mut guard = lock(result);
    guard.compressed += packed;
    guard.note_target(&target_dir);
    Ok(())
}

/// 递归收集文件夹里的文件（尽量容错：读不到的目录跳过）。
fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(path),
                Ok(kind) if kind.is_file() => files.push(path),
                _ => {}
            }
        }
    }
    files.sort();
    files
}

// ---------------------------------------------------------------- 冲突与复制

fn required_target(rule: &Rule, src: &Path) -> Result<PathBuf, ItemError> {
    let raw = rule.target_path.trim();
    if raw.is_empty() {
        return Err(ItemError::fail("未设置目标文件夹"));
    }
    Ok(resolve_target(raw, src))
}

/// 解析目标文件夹：绝对路径原样使用，相对路径以 `src` 所在文件夹为基准。
///
/// 例如目标写 `picture`、拖入 `D:\123\aaa.jpg`，落点是 `D:\123\picture`；
/// `..\归档` 这类写法同样按源文件夹推算。
fn resolve_target(raw: &str, src: &Path) -> PathBuf {
    let expanded = PathBuf::from(rules::expand_env(raw.trim()));
    if expanded.is_absolute() {
        return expanded;
    }
    join_relative(src.parent(), &expanded)
}

/// 压缩是整批写同一个 ZIP，相对目标只能落在同一个基准文件夹里。
fn batch_target(raw: &str, items: &[PathBuf]) -> Result<PathBuf, String> {
    let expanded = PathBuf::from(rules::expand_env(raw.trim()));
    if expanded.is_absolute() {
        return Ok(expanded);
    }

    let mut base: Option<&Path> = None;
    for parent in items.iter().filter_map(|item| item.parent()) {
        match base {
            Some(known) if known != parent => {
                return Err("相对路径目标要求整批文件来自同一个文件夹".to_owned());
            }
            Some(_) => {}
            None => base = Some(parent),
        }
    }

    Ok(join_relative(base, &expanded))
}

/// 相对路径拼到基准文件夹上；拿不到基准时保持原样（即相对当前工作目录）。
fn join_relative(base: Option<&Path>, relative: &Path) -> PathBuf {
    match base {
        Some(base) if !base.as_os_str().is_empty() => normalize(&base.join(relative)),
        _ => relative.to_path_buf(),
    }
}

/// 按策略处理同名目标：换名、覆盖或跳过。
fn resolve_conflict(path: &Path, policy: Conflict) -> Result<PathBuf, ItemError> {
    let file_exists = path.is_file();
    let directory_exists = path.is_dir();
    if !file_exists && !directory_exists {
        return Ok(path.to_path_buf());
    }

    match policy {
        Conflict::Overwrite => {
            if directory_exists && !file_exists {
                fs::remove_dir_all(path).map_err(|error| fs_error(path, error))?;
            } else {
                fs::remove_file(path).map_err(|error| fs_error(path, error))?;
            }
            Ok(path.to_path_buf())
        }
        Conflict::Skip => Err(ItemError::skip(format!("已存在：{}", path.display()))),
        Conflict::AutoRename => Ok(next_available(path)),
    }
}

/// 自动重命名的下一个候选：`name (2).ext`、`name (3).ext`……
fn next_available(path: &Path) -> PathBuf {
    let directory = path.parent().unwrap_or_else(|| Path::new(""));
    let name = rules::file_name(path);
    let (stem, extension) = rules::split_extension(&name);

    let mut index = 2u32;
    loop {
        let candidate = directory.join(format!("{stem} ({index}){extension}"));
        if !candidate.exists() {
            return candidate;
        }
        index += 1;
    }
}

/// ZIP 条目的自动重命名，同样生成 `name (2).ext`，保留目录前缀。
fn next_entry_name(names: &HashSet<String>, entry_name: &str) -> String {
    let (directory, name) = match entry_name.rfind('/') {
        Some(slash) => (&entry_name[..=slash], &entry_name[slash + 1..]),
        None => ("", entry_name),
    };
    let (stem, extension) = rules::split_extension(name);

    let mut index = 2u32;
    loop {
        let candidate = format!("{directory}{stem} ({index}){extension}");
        if !names.contains(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

fn move_file_with_retry(src: &Path, destination: &Path, policy: Conflict) -> Result<(), ItemError> {
    let mut destination = destination.to_path_buf();
    for attempt in 0..=MAX_ATTEMPTS {
        match fs::rename(src, &destination) {
            Ok(()) => return Ok(()),
            Err(error) => {
                if policy == Conflict::AutoRename
                    && attempt < MAX_ATTEMPTS
                    && destination.exists()
                {
                    destination = next_available(&destination);
                    continue;
                }
                if is_cross_device(&error) {
                    // 跨卷：先复制再删除源文件。
                    copy_file_with_retry(src, &destination, Conflict::Overwrite)?;
                    fs::remove_file(src).map_err(|error| fs_error(src, error))?;
                    return Ok(());
                }
                return Err(ItemError::fail(format!("{}: {error}", src.display())));
            }
        }
    }
    Err(ItemError::fail("无法移动文件"))
}

fn copy_file_with_retry(src: &Path, destination: &Path, policy: Conflict) -> Result<(), ItemError> {
    let mut destination = destination.to_path_buf();
    for attempt in 0..=MAX_ATTEMPTS {
        match fs::copy(src, &destination) {
            Ok(_) => return Ok(()),
            Err(error) => {
                if policy == Conflict::AutoRename
                    && attempt < MAX_ATTEMPTS
                    && destination.exists()
                {
                    destination = next_available(&destination);
                    continue;
                }
                return Err(ItemError::fail(format!("{}: {error}", src.display())));
            }
        }
    }
    Err(ItemError::fail("无法复制文件"))
}

fn move_dir(src: &Path, destination: &Path, policy: Conflict) -> Result<(), ItemError> {
    let mut destination = destination.to_path_buf();
    let mut attempt = 0usize;
    loop {
        match fs::rename(src, &destination) {
            Ok(()) => return Ok(()),
            Err(error) => {
                if policy == Conflict::AutoRename && attempt < MAX_ATTEMPTS && destination.exists()
                {
                    attempt += 1;
                    destination = next_available(&destination);
                    continue;
                }
                if is_cross_device(&error) {
                    // 跨卷：复制整棵树再删源目录（失败就不删，避免丢数据）。
                    copy_dir_core(src, &destination, Conflict::Overwrite, None, &quiet)?;
                    fs::remove_dir_all(src).map_err(|error| fs_error(src, error))?;
                    return Ok(());
                }
                return Err(ItemError::fail(format!("{}: {error}", src.display())));
            }
        }
    }
}

/// 递归复制目录。`result` 为 `Some` 时按文件消化冲突与失败；为 `None`
/// （跨卷移动）时任何失败都往上抛，避免删掉没复制完整的源目录。
fn copy_dir_core(
    src: &Path,
    destination: &Path,
    policy: Conflict,
    result: Option<&Mutex<ProcessResult>>,
    log: &(dyn Fn(&str) + Sync),
) -> Result<(), ItemError> {
    fs::create_dir_all(destination).map_err(|error| fs_error(destination, error))?;

    let mut files: Vec<PathBuf> = Vec::new();
    let mut directories: Vec<PathBuf> = Vec::new();
    let entries = fs::read_dir(src).map_err(|error| fs_error(src, error))?;
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => directories.push(path),
            Ok(_) => files.push(path),
            Err(_) => {}
        }
    }
    files.sort();
    directories.sort();

    let failures: Mutex<Vec<ItemError>> = Mutex::new(Vec::new());
    for_each(&files, &|_, file| {
        let outcome = resolve_conflict(&destination.join(rules::file_name(file)), policy)
            .and_then(|target| copy_file_with_retry(file, &target, policy));
        if let Err(error) = outcome {
            match result {
                Some(result) => record_item_error(result, file, error, log),
                None => lock(&failures).push(error),
            }
        }
    });

    let first_failure = failures
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .into_iter()
        .next();
    if let Some(error) = first_failure {
        return Err(error);
    }

    for directory in directories {
        let target = destination.join(rules::file_name(&directory));
        copy_dir_core(&directory, &target, policy, result, log)?;
    }
    Ok(())
}

fn is_cross_device(error: &io::Error) -> bool {
    // Windows: ERROR_NOT_SAME_DEVICE(17)，Unix: EXDEV(18)。
    const CROSS_DEVICE: i32 = if cfg!(windows) { 17 } else { 18 };
    error.raw_os_error() == Some(CROSS_DEVICE)
}

fn fs_error(path: &Path, error: io::Error) -> ItemError {
    ItemError::fail(fs_error_message(path, error))
}

fn fs_error_message(path: &Path, error: io::Error) -> String {
    format!("{}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Action;

    fn scratch(label: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("droplite-{label}-{}", crate::model::new_id()));
        fs::create_dir_all(&directory).expect("应当能建临时目录");
        directory
    }

    fn profile_with(rule: Rule) -> Profile {
        Profile {
            destinations: vec![rule],
            ..Profile::default()
        }
    }

    #[test]
    fn summary_and_targets_read_naturally() {
        let mut result = ProcessResult::default();
        assert_eq!(result.summary(), "没有可处理的文件");

        result.moved = 2;
        result.skipped = 1;
        assert_eq!(result.summary(), "已移动 2，跳过 1");

        result.note_target(Path::new(r"D:\pics"));
        result.note_target(Path::new(r"D:\pics"));
        result.note_target(Path::new(r"D:\docs"));
        assert_eq!(result.target_summary(), r"D:\pics、D:\docs");

        result.note_target(Path::new(r"D:\music"));
        assert_eq!(result.target_summary(), r"D:\pics、D:\docs 等 3 处");
    }

    #[test]
    fn next_available_counts_from_two() {
        let directory = scratch("next-available");
        fs::write(directory.join("a.txt"), b"1").unwrap();
        fs::write(directory.join("a (2).txt"), b"2").unwrap();
        let next = next_available(&directory.join("a.txt"));
        assert_eq!(next.file_name().unwrap(), "a (3).txt");

        let existing: HashSet<String> = ["dir/a.txt".to_owned(), "dir/a (2).txt".to_owned()]
            .into_iter()
            .collect();
        assert_eq!(next_entry_name(&existing, "dir/a.txt"), "dir/a (3).txt");

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn moves_a_file_into_the_target() {
        let directory = scratch("move");
        let source = directory.join("report.pdf");
        fs::write(&source, b"hello").unwrap();
        let target = directory.join("target");

        let rule = Rule {
            action: Action::Move,
            target_path: target.display().to_string(),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[source.clone()], &quiet);

        assert_eq!(result.moved, 1);
        assert!(!source.exists(), "源文件应当已被移走");
        assert_eq!(fs::read(target.join("report.pdf")).unwrap(), b"hello");

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn copying_twice_auto_renames() {
        let directory = scratch("copy");
        let source = directory.join("photo.jpg");
        fs::write(&source, b"pixels").unwrap();
        let target = directory.join("target");

        let rule = Rule {
            action: Action::Copy,
            target_path: target.display().to_string(),
            conflict: Conflict::AutoRename,
            ..Rule::default()
        };
        let profile = profile_with(rule);
        process(&profile, &[source.clone()], &quiet);
        let second = process(&profile, &[source.clone()], &quiet);

        assert_eq!(second.copied, 1);
        assert!(target.join("photo.jpg").is_file());
        assert!(target.join("photo (2).jpg").is_file());

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn skip_policy_reports_a_skip() {
        let directory = scratch("skip");
        let source = directory.join("a.txt");
        fs::write(&source, b"new").unwrap();
        let target = directory.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("a.txt"), b"old").unwrap();

        let rule = Rule {
            action: Action::Copy,
            target_path: target.display().to_string(),
            conflict: Conflict::Skip,
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[source.clone()], &quiet);

        assert_eq!(result.skipped, 1);
        assert_eq!(result.copied, 0);
        assert_eq!(fs::read(target.join("a.txt")).unwrap(), b"old");

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn rename_uses_the_template() {
        let directory = scratch("rename");
        let source = directory.join("photo.jpg");
        fs::write(&source, b"x").unwrap();

        let rule = Rule {
            action: Action::Rename,
            target_path: "{name}_done{ext}".into(),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[source.clone()], &quiet);

        assert_eq!(result.renamed, 1);
        assert!(directory.join("photo_done.jpg").is_file());
        assert!(!source.exists());

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn compressing_appends_into_one_archive() {
        let directory = scratch("compress");
        let target = directory.join("target");
        let rule = Rule {
            action: Action::Compress,
            target_path: target.display().to_string(),
            zip_name: "Bundle".into(),
            ..Rule::default()
        };
        let profile = profile_with(rule);

        let first = directory.join("a.txt");
        fs::write(&first, b"one").unwrap();
        process(&profile, &[first], &quiet);

        // 同名文件再压一次：默认自动改名为 a (2).txt。
        let second = directory.join("a.txt");
        fs::write(&second, b"two").unwrap();
        let result = process(&profile, &[second], &quiet);
        assert_eq!(result.compressed, 1);

        let zip_path = target.join("Bundle.zip");
        let file = File::open(&zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        assert_eq!(archive.len(), 2);
        let mut names: Vec<String> = Vec::new();
        for index in 0..archive.len() {
            names.push(archive.by_index(index).unwrap().name().to_owned());
        }
        names.sort();
        assert_eq!(names, vec!["a (2).txt", "a.txt"]);

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn extracting_blocks_traversal_entries() {
        use std::io::Write;

        let directory = scratch("extract");
        let archive_path = directory.join("evil.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("../../escaped.txt", options).unwrap();
            writer.write_all(b"nope").unwrap();
            writer.start_file("inside.txt", options).unwrap();
            writer.write_all(b"ok").unwrap();
            writer.finish().unwrap();
        }

        let target = directory.join("out");
        let rule = Rule {
            action: Action::Extract,
            target_path: target.display().to_string(),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[archive_path], &quiet);

        assert_eq!(result.extracted, 1);
        assert_eq!(result.skipped, 1);
        assert!(target.join("inside.txt").is_file());
        assert!(!directory.join("escaped.txt").exists());

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn relative_target_lands_next_to_the_source() {
        let root = scratch("relative");
        let source_dir = root.join("123");
        fs::create_dir_all(&source_dir).unwrap();
        let source = source_dir.join("aaa.jpg");
        fs::write(&source, b"pixels").unwrap();

        let rule = Rule {
            action: Action::Move,
            target_path: "picture".into(),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[source.clone()], &quiet);

        assert_eq!(result.moved, 1);
        assert_eq!(
            fs::read(source_dir.join("picture").join("aaa.jpg")).unwrap(),
            b"pixels"
        );
        assert!(!source.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn relative_target_can_step_out_of_the_source_folder() {
        let root = scratch("relative-up");
        let source_dir = root.join("drop");
        fs::create_dir_all(&source_dir).unwrap();
        let source = source_dir.join("note.txt");
        fs::write(&source, b"text").unwrap();

        let rule = Rule {
            action: Action::Copy,
            target_path: format!("..{}archive", std::path::MAIN_SEPARATOR),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[source.clone()], &quiet);

        assert_eq!(result.copied, 1);
        assert!(source.exists(), "复制要保留原件");
        assert_eq!(
            fs::read(root.join("archive").join("note.txt")).unwrap(),
            b"text"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn relative_compress_target_lands_beside_the_files() {
        let root = scratch("relative-compress");
        let source_dir = root.join("123");
        fs::create_dir_all(&source_dir).unwrap();
        let source = source_dir.join("a.txt");
        fs::write(&source, b"one").unwrap();

        let rule = Rule {
            action: Action::Compress,
            target_path: "zip".into(),
            zip_name: "Bundle".into(),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[source], &quiet);

        assert_eq!(result.compressed, 1);
        assert!(source_dir.join("zip").join("Bundle.zip").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn relative_compress_target_rejects_mixed_folders() {
        let root = scratch("relative-mixed");
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        let first = left.join("a.txt");
        let second = right.join("b.txt");
        fs::write(&first, b"1").unwrap();
        fs::write(&second, b"2").unwrap();

        let rule = Rule {
            action: Action::Compress,
            target_path: "zip".into(),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[first, second], &quiet);

        assert_eq!(result.failed, 2);
        assert!(result
            .errors
            .iter()
            .any(|error| error.contains("同一个文件夹")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unmatched_files_are_ignored() {
        let directory = scratch("ignore");
        let source = directory.join("notes.txt");
        fs::write(&source, b"x").unwrap();

        let rule = Rule {
            action: Action::Move,
            pattern: "*.jpg".into(),
            target_path: directory.join("target").display().to_string(),
            ..Rule::default()
        };
        let result = process(&profile_with(rule), &[source.clone()], &quiet);

        assert_eq!(result.ignored, 1);
        assert!(source.exists());

        let _ = fs::remove_dir_all(&directory);
    }
}
