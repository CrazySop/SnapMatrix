//! Editable JSON configuration and conversion at the frozen snap-types boundary.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use snap_types::{
    AnchorMode, CaptureMode, CellCoord, CompanionCellRule, ConflictPolicy, ExcelLayoutRule,
    ExcelStepPolicy, FileNamingRule, MonitorScope, OfficeRoutePolicy, OutputProfile,
    PageOrientation, WordLayoutRule,
};

pub const SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ui {
    pub theme: Theme,
    pub history: bool,
    pub drag_card: bool,
    pub save_directory: PathBuf,
}
impl Default for Ui {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            history: true,
            drag_card: false,
            save_directory: PathBuf::new(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinPrefs {
    pub border: bool,
    pub opacity: u8,
    pub zoom: u16,
}
impl Default for PinPrefs {
    fn default() -> Self {
        Self {
            border: true,
            opacity: 100,
            zoom: 100,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapturePrefs {
    pub rgb: bool,
    pub repeat: bool,
    pub stroke: u8,
    pub color: u32,
    #[serde(with = "MonitorScopeDef")]
    pub scope: MonitorScope,
}
impl Default for CapturePrefs {
    fn default() -> Self {
        Self {
            rgb: false,
            repeat: false,
            stroke: 2,
            color: 0xe53232,
            scope: MonitorScope::CursorMonitor,
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Targets {
    pub word: Option<PathBuf>,
    pub excel: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    Capture,
    Window,
    Pin,
    Fullscreen,
    Launcher,
    RestorePins,
    Profile(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub action: Action,
    pub key: Option<String>,
}

pub fn bindings_v2() -> Vec<Binding> {
    use Action::{Capture, Fullscreen, Launcher, Pin, RestorePins, Window};
    [
        (Capture, "Ctrl+Alt+A"),
        (Window, "Ctrl+Alt+W"),
        (Pin, "Ctrl+Alt+T"),
        (Fullscreen, "Ctrl+Alt+F"),
        (Launcher, "Ctrl+Alt+S"),
        (RestorePins, "Ctrl+Alt+P"),
    ]
    .into_iter()
    .map(|(action, key)| Binding {
        action,
        key: Some(key.into()),
    })
    .collect()
}

pub fn binding_issues(bindings: &[Binding]) -> Vec<(usize, String)> {
    let mut seen = std::collections::HashMap::new();
    let mut issues = Vec::new();
    for (i, b) in bindings.iter().enumerate() {
        let Some(key) = &b.key else { continue };
        match snap_capture::parse_hotkey(key) {
            Err(_) => issues.push((i, format!("{key} 无效"))),
            Ok((_, 0x7b)) => issues.push((i, "F12 是系统保留键".into())),
            Ok(hotkey) => {
                if let Some(other) = seen.insert(hotkey, i) {
                    issues.push((i, format!("{key} 与第 {} 行冲突", other + 1)));
                }
            }
        }
    }
    issues
}

fn import_bindings(profiles: &[ProfileDto]) -> Vec<Binding> {
    let mut legacy = Vec::new();
    let mut used = HashSet::new();
    for p in profiles {
        let Ok(hotkey) = snap_capture::parse_hotkey(&p.hotkey) else {
            continue;
        };
        let default_clip_key = snap_capture::parse_hotkey("Ctrl+Alt+A").ok();
        if p.profile_id == "clipboard"
            && (hotkey == (Default::default(), 0x70) || Some(hotkey) == default_clip_key)
            && p.mode == CaptureMode::RegionInteractive
            && p.copy_to_clipboard
            && p.file_sink.is_none()
            && p.word_sink.is_none()
            && p.excel_sink.is_none()
        {
            continue;
        }
        used.insert(hotkey);
        legacy.push(Binding {
            action: Action::Profile(p.profile_id.clone()),
            key: (hotkey.1 != 0x7b).then(|| p.hotkey.clone()),
        });
    }
    let mut defaults = bindings_v2();
    for b in &mut defaults {
        if b.key
            .as_deref()
            .and_then(|s| snap_capture::parse_hotkey(s).ok())
            .is_some_and(|k| used.contains(&k))
        {
            b.key = None;
        }
    }
    defaults.extend(legacy);
    defaults
}

/// Resolve paths relative to the application, never the shortcut's working directory.
pub fn resolve_default_paths() -> io::Result<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing executable directory"))?;
    let folder = |name| {
        std::env::var_os(name)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    resolve_paths_in(dir, folder("LOCALAPPDATA"), folder("USERPROFILE"))
}

fn resolve_paths_in(
    exe_dir: &Path,
    local: Option<PathBuf>,
    user: Option<PathBuf>,
) -> io::Result<(PathBuf, PathBuf)> {
    let portable = exe_dir.join("config.json").is_file() || exe_dir.join("portable.flag").is_file();
    let dir = if portable {
        exe_dir.to_owned()
    } else {
        local.map_or_else(|| exe_dir.to_owned(), |p| p.join("SnapMatrix"))
    };
    fs::create_dir_all(&dir)?;
    let config = dir.join("config.json");
    if !config.try_exists()? {
        let captures = match user {
            Some(home) if !portable => home.join("Pictures").join("SnapMatrix"),
            _ => dir.join("Captures"),
        };
        default_industrial_config(&captures).save(&config)?;
    }
    Ok((config, dir.join("cursor.json")))
}

#[test]
fn bootstrap_falls_back_to_the_executable_and_preserves_existing_settings() {
    let dir = std::env::temp_dir().join(format!("snapmatrix-paths-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let (config, cursor) = resolve_paths_in(&dir, None, None).unwrap();
    assert_eq!(cursor, dir.join("cursor.json"));
    assert_eq!(config, dir.join("config.json"));
    let mut saved = default_industrial_config(&dir.join("Captures"));
    assert_eq!(SnapMatrixConfig::load(&config).unwrap(), saved);
    saved.show_cursor_pill = false;
    saved.save(&config).unwrap();
    // A sibling config alone selects portable mode, even if AppData exists.
    let local = dir.join("Local");
    let (path, _) = resolve_paths_in(&dir, Some(local.clone()), Some(dir.clone())).unwrap();
    assert_eq!(SnapMatrixConfig::load(&path).unwrap(), saved);
    assert!(!local.exists());
    fs::remove_file(config).unwrap();
    let (path, _) = resolve_paths_in(&dir, Some(local.clone()), None).unwrap();
    assert_eq!(
        SnapMatrixConfig::load(&path).unwrap(),
        default_industrial_config(&local.join("SnapMatrix/Captures"))
    );
    fs::remove_file(path).unwrap();
    fs::remove_dir(local.join("SnapMatrix")).unwrap();
    fs::remove_dir(local).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageOptimizationDto {
    #[serde(default = "enabled")]
    pub strip_opaque_alpha_rgb24: bool,
    #[serde(default)]
    pub max_long_edge_px: Option<u32>,
}

impl Default for ImageOptimizationDto {
    fn default() -> Self {
        Self {
            strip_opaque_alpha_rgb24: true,
            max_long_edge_px: None,
        }
    }
}

impl From<ImageOptimizationDto> for snap_capture::ImageEncodeOptions {
    fn from(dto: ImageOptimizationDto) -> Self {
        Self {
            strip_opaque_alpha_rgb24: dto.strip_opaque_alpha_rgb24,
            max_long_edge_px: dto.max_long_edge_px,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapMatrixConfig {
    pub schema_version: u32,
    pub active_profile_id: String,
    #[serde(default = "enabled")]
    pub destroy_webview_on_studio_close: bool,
    #[serde(default = "enabled")]
    pub show_cursor_pill: bool,
    #[serde(default)]
    pub image_optimization: ImageOptimizationDto,
    pub profiles: Vec<ProfileDto>,
    #[serde(default)]
    pub ui: Ui,
    #[serde(default = "bindings_v2")]
    pub bindings: Vec<Binding>,
    #[serde(default)]
    pub capture: CapturePrefs,
    #[serde(default)]
    pub pin: PinPrefs,
    #[serde(default)]
    pub recording: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub office_targets: Targets,
}

fn enabled() -> bool {
    true
}

// Serde remote derives keep the shared enums exhaustive without changing snap-types.
#[derive(Serialize, Deserialize)]
#[serde(remote = "MonitorScope")]
enum MonitorScopeDef {
    CursorMonitor,
    PrimaryMonitor,
    AllVirtualDesktop,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "CaptureMode")]
enum CaptureModeDef {
    RegionInteractive,
    RepeatLastRegion,
    ActiveWindowShadowless,
    WindowOrControlPicker,
    FullScreen(#[serde(with = "MonitorScopeDef")] MonitorScope),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ConflictPolicy")]
enum ConflictDef {
    AutoIncrement,
    OverwriteTarget,
    TimestampSuffix,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "PageOrientation")]
enum OrientationDef {
    PortraitA4,
    LandscapeA4,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "OfficeRoutePolicy")]
enum RouteDef {
    AutoDualProbeRot,
    OfflineOoxmlOnly,
    LiveComOnly,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "AnchorMode")]
enum AnchorDef {
    TwoCellMoveAndSize,
    OneCellMoveOnly,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ExcelStepPolicy")]
enum StepDef {
    Down {
        row_step: u32,
    },
    Right {
        col_step: u32,
    },
    Grid {
        grid_cols: u32,
        row_step: u32,
        col_step: u32,
    },
}

// These records map field-for-field in both directions. Excel's A1 conversion is separate.
macro_rules! record_dto {
    ($dto:ident, $rule:ident { $($(#[$attr:meta])* $field:ident: $ty:ty,)* }) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        pub struct $dto {
            $($(#[$attr])* pub $field: $ty,)*
        }
        impl From<$rule> for $dto {
            fn from(rule: $rule) -> Self {
                let $rule { $($field,)* } = rule;
                Self { $($field,)* }
            }
        }
        impl From<$dto> for $rule {
            fn from(dto: $dto) -> Self {
                Self { $($field: dto.$field,)* }
            }
        }
    };
}

record_dto!(
    FileDto,
    FileNamingRule {
        target_dir: PathBuf,
        project_prefix: String,
        pattern: String,
        seq_start: u32,
        seq_padding: u8,
        #[serde(with = "ConflictDef")]
        conflict: ConflictPolicy,
    }
);

record_dto!(WordDto, WordLayoutRule {
    docx_path: PathBuf,
    grid_rows_per_page: u8,
    grid_cols_per_page: u8,
    #[serde(with = "OrientationDef")]
    orientation: PageOrientation,
    page_margins_mm: (f32, f32, f32, f32),
    cell_padding_mm: f32,
    caption_template: Option<String>,
    #[serde(with = "RouteDef")]
    route_policy: OfficeRoutePolicy,
});

record_dto!(
    CompanionDto,
    CompanionCellRule {
        row_offset: i32,
        col_offset: i32,
        value_template: String,
    }
);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExcelDto {
    pub xlsx_path: PathBuf,
    pub sheet_name_template: String,
    pub max_images_per_sheet: u32,
    pub start_cell: String,
    #[serde(with = "StepDef")]
    pub step_policy: ExcelStepPolicy,
    pub cell_span: (u16, u16),
    pub inner_margin_px: u8,
    #[serde(with = "AnchorDef")]
    pub anchor_mode: AnchorMode,
    pub companion_writes: Vec<CompanionDto>,
    #[serde(with = "RouteDef")]
    pub route_policy: OfficeRoutePolicy,
}

impl From<ExcelLayoutRule> for ExcelDto {
    fn from(rule: ExcelLayoutRule) -> Self {
        Self {
            xlsx_path: rule.xlsx_path,
            sheet_name_template: rule.sheet_name_template,
            max_images_per_sheet: rule.max_images_per_sheet,
            start_cell: rule.start_cell.to_a1(),
            step_policy: rule.step_policy,
            cell_span: rule.cell_span,
            inner_margin_px: rule.inner_margin_px,
            anchor_mode: rule.anchor_mode,
            companion_writes: rule.companion_writes.into_iter().map(Into::into).collect(),
            route_policy: rule.route_policy,
        }
    }
}

impl TryFrom<ExcelDto> for ExcelLayoutRule {
    type Error = String;

    fn try_from(dto: ExcelDto) -> Result<Self, String> {
        let cell = CellCoord::parse_a1(&dto.start_cell).map_err(|e| e.to_string())?;
        if !cell.to_a1().eq_ignore_ascii_case(dto.start_cell.trim()) {
            return Err(format!("invalid Excel cell reference: {}", dto.start_cell));
        }
        if dto.sheet_name_template.trim().is_empty() {
            return Err("empty sheet_name_template".into());
        }
        if dto.max_images_per_sheet == 0 {
            return Err("max_images_per_sheet must be positive".into());
        }
        let (rows, cols) = dto.cell_span;
        if rows == 0 || cols == 0 {
            return Err("cell_span dimensions must be positive".into());
        }
        snap_office::compute_excel_aspect_fill_rect(dto.cell_span, dto.inner_margin_px, 1, 1)
            .map_err(|e| e.to_string())?;
        // Bound both axes before calling the shared u32 slot arithmetic. The final
        // partial grid row may not contain the rightmost occupied column.
        let last = dto.max_images_per_sheet - 1;
        let (down, right) = match dto.step_policy {
            ExcelStepPolicy::Down { row_step } if row_step > 0 => {
                (u64::from(last) * u64::from(row_step), 0)
            }
            ExcelStepPolicy::Right { col_step } if col_step > 0 => {
                (0, u64::from(last) * u64::from(col_step))
            }
            ExcelStepPolicy::Grid {
                grid_cols,
                row_step,
                col_step,
            } if grid_cols > 0 && row_step > 0 && col_step > 0 => (
                u64::from(last / grid_cols) * u64::from(row_step),
                u64::from(last.min(grid_cols - 1)) * u64::from(col_step),
            ),
            _ => return Err("Excel steps and grid_cols must be positive".into()),
        };
        if down + u64::from(cell.row) + u64::from(rows) > 1_048_576
            || right + u64::from(cell.col) + u64::from(cols) > 16_384
        {
            return Err("Excel layout exceeds worksheet bounds".into());
        }
        Ok(Self {
            xlsx_path: dto.xlsx_path,
            sheet_name_template: dto.sheet_name_template,
            max_images_per_sheet: dto.max_images_per_sheet,
            start_cell: cell,
            step_policy: dto.step_policy,
            cell_span: dto.cell_span,
            inner_margin_px: dto.inner_margin_px,
            anchor_mode: dto.anchor_mode,
            companion_writes: dto.companion_writes.into_iter().map(Into::into).collect(),
            route_policy: dto.route_policy,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileDto {
    pub profile_id: String,
    pub hotkey: String,
    #[serde(with = "CaptureModeDef")]
    pub mode: CaptureMode,
    pub copy_to_clipboard: bool,
    pub file_sink: Option<FileDto>,
    pub word_sink: Option<WordDto>,
    pub excel_sink: Option<ExcelDto>,
}

impl From<OutputProfile> for ProfileDto {
    fn from(profile: OutputProfile) -> Self {
        Self {
            profile_id: profile.profile_id,
            hotkey: profile.hotkey,
            mode: profile.mode,
            copy_to_clipboard: profile.copy_to_clipboard,
            file_sink: profile.file_sink.map(Into::into),
            word_sink: profile.word_sink.map(Into::into),
            excel_sink: profile.excel_sink.map(Into::into),
        }
    }
}

impl TryFrom<&ProfileDto> for OutputProfile {
    type Error = String;

    fn try_from(profile: &ProfileDto) -> Result<Self, String> {
        if profile.profile_id.trim().is_empty() || profile.hotkey.trim().is_empty() {
            return Err("profile_id and hotkey are required".into());
        }
        if let Some(file) = &profile.file_sink {
            if file.pattern.trim().is_empty() {
                return Err("empty file pattern".into());
            }
        }
        if let Some(word) = &profile.word_sink {
            if word.grid_rows_per_page == 0 || word.grid_cols_per_page == 0 {
                return Err("Word grid dimensions must be positive".into());
            }
            let (t, r, b, l) = word.page_margins_mm;
            let pad = word.cell_padding_mm;
            let (width, height) = match word.orientation {
                PageOrientation::PortraitA4 => (210., 297.),
                PageOrientation::LandscapeA4 => (297., 210.),
            };
            let caption = if word.caption_template.is_some() {
                6.
            } else {
                0.
            };
            if [t, r, b, l, pad].iter().any(|v| !v.is_finite() || *v < 0.)
                || word.grid_cols_per_page > 63
                || l + r + f32::from(word.grid_cols_per_page) * 2. * pad >= width
                || t + b + f32::from(word.grid_rows_per_page) * (2. * pad + caption) >= height
            {
                return Err("invalid Word margins, padding or grid for A4".into());
            }
        }
        Ok(Self {
            profile_id: profile.profile_id.clone(),
            hotkey: profile.hotkey.clone(),
            mode: profile.mode,
            copy_to_clipboard: profile.copy_to_clipboard,
            file_sink: profile.file_sink.clone().map(Into::into),
            word_sink: profile.word_sink.clone().map(Into::into),
            excel_sink: profile
                .excel_sink
                .clone()
                .map(TryInto::try_into)
                .transpose()?,
        })
    }
}

impl SnapMatrixConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "unsupported schema version {}",
                self.schema_version
            ));
        }
        if self.image_optimization.max_long_edge_px == Some(0) {
            return Err("max_long_edge_px must be positive or null".into());
        }
        if !(10..=800).contains(&self.pin.zoom)
            || !(20..=100).contains(&self.pin.opacity)
            || !(1..=32).contains(&self.capture.stroke)
        {
            return Err("贴图比例、透明度或线宽超出范围".into());
        }
        if self.capture.color > 0xffffff {
            return Err("标注颜色应为 #RRGGBB".into());
        }
        if let Some((_, reason)) = binding_issues(&self.bindings).into_iter().next() {
            return Err(reason);
        }
        let mut actions = HashSet::new();
        for binding in &self.bindings {
            if !actions.insert(&binding.action) {
                return Err("duplicate action".into());
            }
            if let Action::Profile(id) = &binding.action {
                self.profile(id)?;
            }
        }
        let mut ids = HashSet::new();
        let mut hotkeys = HashSet::new();
        for dto in &self.profiles {
            OutputProfile::try_from(dto).map_err(|e| format!("{}: {e}", dto.profile_id))?;
            if !ids.insert(dto.profile_id.as_str()) {
                return Err(format!("duplicate profile ID: {}", dto.profile_id));
            }
            let keys = snap_capture::parse_hotkey(&dto.hotkey).map_err(|e| e.to_string())?;
            if !hotkeys.insert(keys) {
                return Err(format!("duplicate hotkey: {}", dto.hotkey));
            }
        }
        if !ids.contains(self.active_profile_id.as_str()) {
            return Err(format!(
                "unknown active profile: {}",
                self.active_profile_id
            ));
        }
        Ok(())
    }

    pub fn profile(&self, id: &str) -> Result<OutputProfile, String> {
        self.profiles
            .iter()
            .find(|p| p.profile_id == id)
            .ok_or_else(|| format!("unknown profile: {id}"))?
            .try_into()
    }

    pub fn active_profile(&self) -> Result<OutputProfile, String> {
        self.profile(&self.active_profile_id)
    }

    /// Progress and preview can use both sinks even on a clipboard-only profile.
    /// Only borrow a missing layout if the session has a single unambiguous choice.
    pub fn session_layout(&self) -> Result<OutputProfile, String> {
        let mut active = self.active_profile()?;
        let mut words = self.profiles.iter().filter_map(|p| p.word_sink.as_ref());
        if active.word_sink.is_none() {
            if let (Some(word), None) = (words.next(), words.next()) {
                active.word_sink = Some(word.clone().into());
            }
        }
        let mut sheets = self.profiles.iter().filter_map(|p| p.excel_sink.as_ref());
        if active.excel_sink.is_none() {
            if let (Some(excel), None) = (sheets.next(), sheets.next()) {
                active.excel_sink = Some(excel.clone().try_into()?);
            }
        }
        Ok(active)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        Self::from_bytes(&fs::read(path)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        let mut config: Self = serde_json::from_slice(bytes)?;
        if config.schema_version == 1 {
            config.bindings = import_bindings(&config.profiles);
            config.schema_version = SCHEMA_VERSION;
        }
        config.validate().map_err(io::Error::other)?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.validate().map_err(io::Error::other)?;
        if path.try_exists()? {
            let bytes = fs::read(path)?;
            if let Ok(old) = serde_json::from_slice::<Self>(&bytes) {
                if old.schema_version == 1 {
                    Self::from_bytes(&bytes)?;
                    let backup = path.with_extension("v1.bak");
                    match File::create_new(&backup) {
                        Ok(mut out) => {
                            out.write_all(&bytes)?;
                            out.sync_all()?;
                        }
                        Err(e)
                            if e.kind() == io::ErrorKind::AlreadyExists
                                && fs::read(backup)? == bytes => {}
                        Err(e) => return Err(e),
                    }
                } else if old.schema_version != SCHEMA_VERSION {
                    return Err(io::Error::other("unsupported schema version"));
                }
            }
        }
        save_json_atomic(path, self)?;
        if Self::load(path)? != *self {
            return Err(io::Error::other("配置回读不一致"));
        }
        Ok(())
    }
}

// Create exclusively beside the destination, so a failed write or rename
// cannot truncate the previous state, even during a concurrent read.
pub(crate) fn save_json_atomic(path: &Path, value: &impl Serialize) -> io::Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value)?)
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let id = SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".snapmatrix-{}-{id}.tmp", std::process::id()));
        match File::create_new(&temp) {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub fn default_industrial_config(base_output_dir: &Path) -> SnapMatrixConfig {
    let workflow = |id: &str, key: &str, mode: CaptureMode| ProfileDto {
        profile_id: id.into(),
        hotkey: key.into(),
        mode,
        copy_to_clipboard: false,
        file_sink: Some(FileDto {
            target_dir: base_output_dir.to_owned(),
            project_prefix: id.into(),
            pattern: "{proj}_{seq:04d}.png".into(),
            seq_start: 1,
            seq_padding: 4,
            conflict: ConflictPolicy::AutoIncrement,
        }),
        word_sink: None,
        excel_sink: None,
    };
    let clipboard = ProfileDto {
        copy_to_clipboard: true,
        file_sink: None,
        ..workflow("clipboard", "Ctrl+Alt+A", CaptureMode::RegionInteractive)
    };
    let archive = workflow("window", "Alt+PrtSc", CaptureMode::ActiveWindowShadowless);
    let mut word = workflow("word", "Ctrl+Shift+W", CaptureMode::RegionInteractive);
    word.word_sink = Some(WordDto {
        docx_path: base_output_dir.join("report.docx"),
        grid_rows_per_page: 2,
        grid_cols_per_page: 2,
        orientation: PageOrientation::PortraitA4,
        page_margins_mm: (15.0, 15.0, 15.0, 15.0),
        cell_padding_mm: 2.0,
        caption_template: Some("{proj} • {seq}".into()),
        route_policy: OfficeRoutePolicy::AutoDualProbeRot,
    });
    let mut excel = workflow("excel", "Ctrl+Shift+E", CaptureMode::RegionInteractive);
    excel.excel_sink = Some(ExcelDto {
        xlsx_path: base_output_dir.join("ledger.xlsx"),
        sheet_name_template: "测试截图_{sheet_seq:02d}".into(),
        max_images_per_sheet: 8,
        start_cell: "B2".into(),
        step_policy: ExcelStepPolicy::Grid {
            grid_cols: 2,
            row_step: 5,
            col_step: 4,
        },
        cell_span: (4, 3),
        inner_margin_px: 4,
        anchor_mode: AnchorMode::TwoCellMoveAndSize,
        companion_writes: vec![CompanionDto {
            row_offset: 4,
            col_offset: 0,
            value_template: "{seq}".into(),
        }],
        route_policy: OfficeRoutePolicy::AutoDualProbeRot,
    });
    let repeat = workflow("repeat", "Ctrl+Shift+R", CaptureMode::RepeatLastRegion);
    SnapMatrixConfig {
        schema_version: SCHEMA_VERSION,
        active_profile_id: clipboard.profile_id.clone(),
        destroy_webview_on_studio_close: true,
        show_cursor_pill: false,
        ui: Ui {
            save_directory: base_output_dir.to_owned(),
            ..Ui::default()
        },
        capture: CapturePrefs::default(),
        bindings: bindings_v2(),
        pin: PinPrefs::default(),
        recording: Default::default(),
        office_targets: Targets::default(),
        image_optimization: ImageOptimizationDto::default(),
        profiles: vec![clipboard, archive, word, excel, repeat],
    }
}

#[cfg(test)]
mod migration {
    use super::*;
    #[test]
    fn v1_preserves_user_sinks_and_backs_up_verbatim_only_on_apply() {
        let path = std::env::temp_dir().join(format!("v1-{}.json", std::process::id()));
        let mut old = default_industrial_config(Path::new("证据"));
        old.show_cursor_pill = true;
        old.schema_version = 1;
        old.profiles[1].hotkey = "Ctrl+Alt+W".into();
        let mut json = serde_json::to_value(&old).unwrap();
        for field in [
            "ui",
            "bindings",
            "capture",
            "pin",
            "recording",
            "office_targets",
        ] {
            json.as_object_mut().unwrap().remove(field);
        }
        let bytes = serde_json::to_vec(&json).unwrap();
        fs::write(&path, &bytes).unwrap();
        let mut v2 = SnapMatrixConfig::load(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(v2.profiles, old.profiles);
        assert_eq!(v2.bindings[1].key, None);
        assert_eq!(v2.bindings[6].key.as_deref(), Some("Ctrl+Alt+W"));
        assert_eq!(v2.bindings[6].action, Action::Profile("window".into()));
        v2.save(&path).unwrap();
        v2.ui.drag_card = true;
        v2.save(&path).unwrap();
        assert_eq!(SnapMatrixConfig::load(&path).unwrap(), v2);
        let backup = path.with_extension("v1.bak");
        assert_eq!(fs::read(&backup).unwrap(), bytes);
        fs::remove_file(backup).unwrap();
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn hotkey_table_normalizes_aliases_and_reserves_f12() {
        let mut rows = bindings_v2();
        assert_eq!(
            rows.iter()
                .filter_map(|b| b.key.as_deref())
                .collect::<Vec<_>>(),
            [
                "Ctrl+Alt+A",
                "Ctrl+Alt+W",
                "Ctrl+Alt+T",
                "Ctrl+Alt+F",
                "Ctrl+Alt+S",
                "Ctrl+Alt+P"
            ]
        );
        assert!(binding_issues(&rows).is_empty());
        rows[1].key = Some("Alt + control + s".into());
        rows[2].key = Some("F12".into());
        rows[3].key = None;
        assert_eq!(
            binding_issues(&rows)
                .iter()
                .map(|r| r.0)
                .collect::<Vec<_>>(),
            [2, 4]
        );
    }
}
