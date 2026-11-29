pub mod json_edit;
pub mod unix_ipc;

pub use json_edit::{
    plan_statusline_connect, plan_statusline_restore, scan_root_object, ConnectEditPlan,
    InsertedSlice, ObjectMemberSpan, ObjectSpan, RestoreAction, RestoreEditPlan, ScannedValueKind,
    StatusLineInstallEdit,
};
#[cfg(unix)]
pub use unix_ipc::{
    prepare_secure_unix_socket_dir, remove_existing_owned_unix_socket,
    verify_unix_socket_client_target,
};
pub use unix_ipc::{
    resolve_unix_ipc_endpoint, validate_client_dir_stat, validate_existing_socket_stat,
    validate_server_dir_stat, validate_server_dir_strict_0700, DirCheckOutcome, DirStat,
    SocketStat, StatusLineIpcIssue, UnixIpcError, UNIX_SOCKET_MAX_PATH_BYTES,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const IPC_SCHEMA_VERSION: u32 = 1;
pub const MAX_IPC_MESSAGE_BYTES: usize = 64 * 1024;
pub const BRIDGE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const IPC_ENDPOINT_ENV_VAR: &str = "QUOTAPACER_IPC_ENDPOINT";
pub const BRIDGE_BINARY_STEM: &str = "quotapacer-bridge";

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

static ATOMIC_WRITE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonLineEnding {
    Lf,
    Crlf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JsonIndent {
    Compact,
    Pretty(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JsonFormat {
    pub has_bom: bool,
    pub line_ending: JsonLineEnding,
    pub indent: JsonIndent,
    pub trailing_newline: bool,
}

impl JsonFormat {
    pub fn default_pretty() -> Self {
        Self {
            has_bom: false,
            line_ending: JsonLineEnding::Lf,
            indent: JsonIndent::Pretty("  ".to_string()),
            trailing_newline: true,
        }
    }

    pub fn detect(raw_bytes: &[u8]) -> Self {
        let (has_bom, body) = strip_utf8_bom(raw_bytes);
        if body.iter().all(u8::is_ascii_whitespace) {
            return Self {
                has_bom,
                ..Self::default_pretty()
            };
        }
        let Ok(text) = std::str::from_utf8(body) else {
            return Self {
                has_bom,
                ..Self::default_pretty()
            };
        };
        let line_ending = detect_line_ending(text);
        let trailing_newline = text.ends_with('\n');
        let trimmed_end = text.trim_end_matches(['\r', '\n']);
        let indent = detect_indent(trimmed_end);
        Self {
            has_bom,
            line_ending,
            indent,
            trailing_newline,
        }
    }
}

pub fn strip_utf8_bom(bytes: &[u8]) -> (bool, &[u8]) {
    if let Some(rest) = bytes.strip_prefix(UTF8_BOM) {
        (true, rest)
    } else {
        (false, bytes)
    }
}

pub fn parse_json_bytes(raw_bytes: &[u8]) -> Result<Value, serde_json::Error> {
    let (_, body) = strip_utf8_bom(raw_bytes);
    serde_json::from_slice(body)
}

fn detect_line_ending(text: &str) -> JsonLineEnding {
    let bytes = text.as_bytes();
    if let Some(pos) = bytes.iter().position(|&byte| byte == b'\n') {
        if pos > 0 && bytes[pos - 1] == b'\r' {
            return JsonLineEnding::Crlf;
        }
    }
    JsonLineEnding::Lf
}

fn detect_indent(trimmed_end: &str) -> JsonIndent {
    if !trimmed_end.contains('\n') {
        if trimmed_end.trim() == "{}" {
            return JsonIndent::Pretty("  ".to_string());
        }
        return JsonIndent::Compact;
    }
    for line in trimmed_end.split('\n').skip(1) {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim().is_empty() {
            continue;
        }
        let indent_len = line
            .bytes()
            .take_while(|&byte| byte == b' ' || byte == b'\t')
            .count();
        if indent_len > 0 {
            return JsonIndent::Pretty(line[..indent_len].to_string());
        }
    }
    JsonIndent::Pretty("  ".to_string())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeRateLimitWindow {
    pub used_percentage: f64,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatusLineMessage {
    pub schema_version: u32,
    pub bridge_version: String,
    pub config_dir: String,
    pub observed_at: i64,
    pub five_hour: Option<BridgeRateLimitWindow>,
    pub seven_day: Option<BridgeRateLimitWindow>,
}

impl BridgeStatusLineMessage {
    pub fn validate(&self) -> bool {
        if self.schema_version != IPC_SCHEMA_VERSION {
            return false;
        }
        if self.bridge_version.trim().is_empty() || self.config_dir.trim().is_empty() {
            return false;
        }
        if self.observed_at <= 0 {
            return false;
        }
        if self.five_hour.is_none() && self.seven_day.is_none() {
            return false;
        }
        let valid_window = |window: &Option<BridgeRateLimitWindow>| match window {
            Some(entry) => {
                entry.used_percentage.is_finite() && (0.0..=100.0).contains(&entry.used_percentage)
            }
            None => true,
        };
        valid_window(&self.five_hour) && valid_window(&self.seven_day)
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() || bytes.len() > MAX_IPC_MESSAGE_BYTES {
            return None;
        }
        let parsed: Self = serde_json::from_slice(bytes).ok()?;
        parsed.validate().then_some(parsed)
    }
}

pub fn home_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("USERPROFILE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
}

pub fn default_claude_config_dir() -> Option<PathBuf> {
    home_directory().map(|home| home.join(".claude"))
}

pub fn effective_claude_config_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    default_claude_config_dir()
}

pub fn default_app_config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(|dir| PathBuf::from(dir).join("com.quotapacer.desktop"))
    }
    #[cfg(target_os = "macos")]
    {
        home_directory().map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("com.quotapacer.desktop")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_directory().map(|home| home.join(".config")))
            .map(|dir| dir.join("com.quotapacer.desktop"))
    }
}

pub fn default_stable_bridge_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(|dir| {
                PathBuf::from(dir)
                    .join("QuotaPacer")
                    .join("bin")
                    .join(format!("{BRIDGE_BINARY_STEM}.exe"))
            })
    }
    #[cfg(target_os = "macos")]
    {
        home_directory().map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("QuotaPacer")
                .join("bin")
                .join(BRIDGE_BINARY_STEM)
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_directory().map(|home| home.join(".local").join("share")))
            .map(|dir| dir.join("QuotaPacer").join("bin").join(BRIDGE_BINARY_STEM))
    }
}

pub fn normalize_config_dir(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let path = PathBuf::from(trimmed);
    let resolved = canonicalize_or_ancestor(&path);
    let mut text = resolved.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = text.strip_prefix("//?/") {
        text = stripped.to_string();
    }
    while text.len() > 1 && text.ends_with('/') {
        if cfg!(windows) && text.len() == 3 && text.as_bytes()[1] == b':' {
            break;
        }
        text.pop();
    }
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    }
}

fn canonicalize_or_ancestor(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved;
    }
    let mut missing_suffix = Vec::new();
    let mut current = path;
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            missing_suffix.push(name.to_os_string());
        }
        if parent.as_os_str().is_empty() {
            break;
        }
        if let Ok(mut resolved_parent) = fs::canonicalize(parent) {
            for component in missing_suffix.into_iter().rev() {
                resolved_parent.push(component);
            }
            return resolved_parent;
        }
        current = parent;
    }
    path.to_path_buf()
}

pub fn ipc_endpoint() -> String {
    if let Some(explicit) = env::var_os(IPC_ENDPOINT_ENV_VAR).filter(|value| !value.is_empty()) {
        return explicit.to_string_lossy().into_owned();
    }
    default_ipc_endpoint()
}

pub fn default_ipc_endpoint() -> String {
    #[cfg(windows)]
    {
        let user_seed = env::var("USERDOMAIN")
            .unwrap_or_default()
            .chars()
            .chain(std::iter::once('\\'))
            .chain(
                env::var("USERNAME")
                    .unwrap_or_else(|_| "user".to_string())
                    .chars(),
            )
            .collect::<String>()
            .to_ascii_lowercase();
        let hash = fnv1a_64(user_seed.as_bytes());
        format!(r"\\.\pipe\QuotaPacer.ClaudeStatusLine.{hash:016x}")
    }
    #[cfg(unix)]
    {
        let xdg_runtime_dir = env::var_os("XDG_RUNTIME_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let xdg_state_home = env::var_os("XDG_STATE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let home = home_directory();
        let user = env::var("USER").unwrap_or_else(|_| "user".to_string());
        resolve_unix_ipc_endpoint(
            xdg_runtime_dir.as_deref(),
            xdg_state_home.as_deref(),
            home.as_deref(),
            &user,
            cfg!(target_os = "macos"),
        )
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

const BASE64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// RFC 4648 §5 base64url encoder without padding (`=`).
/// Output never contains `+`, `/`, or `=`.
pub fn encode_base64url(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut index = 0;
    while index + 3 <= input.len() {
        let triple = (u32::from(input[index]) << 16)
            | (u32::from(input[index + 1]) << 8)
            | u32::from(input[index + 2]);
        out.push(BASE64URL_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[(triple & 0x3f) as usize] as char);
        index += 3;
    }
    match input.len() - index {
        1 => {
            let value = u32::from(input[index]) << 16;
            out.push(BASE64URL_ALPHABET[((value >> 18) & 0x3f) as usize] as char);
            out.push(BASE64URL_ALPHABET[((value >> 12) & 0x3f) as usize] as char);
        }
        2 => {
            let value = (u32::from(input[index]) << 16) | (u32::from(input[index + 1]) << 8);
            out.push(BASE64URL_ALPHABET[((value >> 18) & 0x3f) as usize] as char);
            out.push(BASE64URL_ALPHABET[((value >> 12) & 0x3f) as usize] as char);
            out.push(BASE64URL_ALPHABET[((value >> 6) & 0x3f) as usize] as char);
        }
        _ => {}
    }
    out
}

/// RFC 4648 §5 base64url decoder (unpadded).
pub fn decode_base64url(encoded: &str) -> Option<Vec<u8>> {
    let bytes = encoded.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut index = 0;
    while index < bytes.len() {
        let remaining = bytes.len() - index;
        if remaining >= 4 {
            let a = decode_b64_digit(bytes[index])?;
            let b = decode_b64_digit(bytes[index + 1])?;
            let c = decode_b64_digit(bytes[index + 2])?;
            let d = decode_b64_digit(bytes[index + 3])?;
            let triple =
                (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
            out.push(((triple >> 16) & 0xff) as u8);
            out.push(((triple >> 8) & 0xff) as u8);
            out.push((triple & 0xff) as u8);
            index += 4;
        } else if remaining == 3 {
            let a = decode_b64_digit(bytes[index])?;
            let b = decode_b64_digit(bytes[index + 1])?;
            let c = decode_b64_digit(bytes[index + 2])?;
            if (c & 0x03) != 0 {
                return None;
            }
            let triple = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6);
            out.push(((triple >> 16) & 0xff) as u8);
            out.push(((triple >> 8) & 0xff) as u8);
            index += 3;
        } else if remaining == 2 {
            let a = decode_b64_digit(bytes[index])?;
            let b = decode_b64_digit(bytes[index + 1])?;
            if (b & 0x0f) != 0 {
                return None;
            }
            let triple = (u32::from(a) << 18) | (u32::from(b) << 12);
            out.push(((triple >> 16) & 0xff) as u8);
            index += 2;
        } else {
            return None;
        }
    }
    Some(out)
}

fn decode_b64_digit(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BridgeCommandKind {
    Chain {
        bridge_path: String,
        encoded_original: String,
        original_command: String,
    },
    Sink {
        bridge_path: String,
    },
}

impl BridgeCommandKind {
    pub fn bridge_path(&self) -> &str {
        match self {
            Self::Chain { bridge_path, .. } | Self::Sink { bridge_path } => bridge_path,
        }
    }

    pub fn original_command(&self) -> Option<&str> {
        match self {
            Self::Chain {
                original_command, ..
            } => Some(original_command.as_str()),
            Self::Sink { .. } => None,
        }
    }
}

pub fn build_chain_command(bridge_path: &str, original_command: &str) -> String {
    let encoded = encode_base64url(original_command.as_bytes());
    format!("{bridge_path} statusline --chain {encoded}")
}

pub fn build_sink_command(bridge_path: &str) -> String {
    format!("{bridge_path} statusline --sink")
}

/// Parses a top-level QuotaPacer bridge statusLine command.
/// Returns `None` if the command is wrapped in shell syntax (`&&`, `|`, etc.) or is not our exact form.
pub fn parse_bridge_command(command: &str) -> Option<BridgeCommandKind> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Any shell chaining/redirection metacharacter means this is not a pure single bridge call.
    if trimmed.contains(['|', '&', ';', '>', '<', '\n', '\r', '`', '$', '"', '\'']) {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.len() < 3 {
        return None;
    }
    let bridge_path = tokens[0];
    if !is_bridge_binary_token(bridge_path) {
        return None;
    }
    if tokens[1] != "statusline" {
        return None;
    }
    match (tokens[2], tokens.get(3), tokens.len()) {
        ("--sink", None, 3) => Some(BridgeCommandKind::Sink {
            bridge_path: bridge_path.to_string(),
        }),
        ("--chain", Some(&encoded), 4) => {
            let decoded_bytes = decode_base64url(encoded)?;
            let original_command = String::from_utf8(decoded_bytes).ok()?;
            Some(BridgeCommandKind::Chain {
                bridge_path: bridge_path.to_string(),
                encoded_original: encoded.to_string(),
                original_command,
            })
        }
        _ => None,
    }
}

/// Returns true if the command contains a trace of QuotaPacer's bridge anywhere (including wrapped/nested).
pub fn contains_bridge_invocation(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    lower.contains(BRIDGE_BINARY_STEM) && lower.contains("statusline")
}

fn is_bridge_binary_token(token: &str) -> bool {
    let normalized = token.replace('\\', "/");
    let file_name = normalized
        .rsplit('/')
        .next()
        .unwrap_or(&normalized)
        .to_ascii_lowercase();
    file_name == BRIDGE_BINARY_STEM || file_name == format!("{BRIDGE_BINARY_STEM}.exe")
}

/// Formats a bridge executable path for use inside `statusLine.command` without spaces.
/// On Windows, uses `GetShortPathNameW` (8.3 short path) whenever the path contains whitespace,
/// then converts backslashes to forward slashes so Git Bash and PowerShell interpret it identically.
pub fn format_bridge_path_for_command(path: &Path) -> Result<String, String> {
    let raw = path.to_string_lossy().into_owned();
    #[cfg(windows)]
    let resolved = {
        if raw.chars().any(char::is_whitespace) {
            windows_short_path(path).unwrap_or(raw)
        } else {
            raw
        }
    };
    #[cfg(not(windows))]
    let resolved = raw;

    let mut slash_path = resolved.replace('\\', "/");
    if let Some(stripped) = slash_path.strip_prefix("//?/") {
        slash_path = stripped.to_string();
    }
    if slash_path.chars().any(char::is_whitespace) {
        return Err(format!(
            "브리지 실행 파일 경로에 공백이 포함되어 있고 8.3 짧은 경로로 변환할 수 없습니다: {slash_path}"
        ));
    }
    Ok(slash_path)
}

#[cfg(windows)]
pub fn windows_short_path(path: &Path) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated UTF-16. First call queries required buffer length.
    let needed = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u16; needed as usize];
    // SAFETY: `buffer` has length `needed`, sufficient for the NUL-terminated short path.
    let written = unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), needed) };
    if written == 0 || written >= needed {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..written as usize]))
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusLineStateFile {
    pub schema_version: u32,
    #[serde(default)]
    pub profiles: BTreeMap<String, ManagedProfileRecord>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedProfileRecord {
    pub profile_path: String,
    pub config_dir: String,
    pub original_command: Option<String>,
    pub installed_command: String,
    pub bridge_path: String,
    pub bridge_version: String,
    pub connected_at: i64,
    #[serde(default)]
    pub last_reconnected_at: Option<i64>,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_edit: Option<StatusLineInstallEdit>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreOutcome {
    RestoredExact,
    PeeledBridgeLayer,
    SkippedNotOwned,
    SkippedMissingFile,
}

pub fn load_state_file(path: &Path) -> StatusLineStateFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|contents| serde_json::from_str::<StatusLineStateFile>(&contents).ok())
        .unwrap_or(StatusLineStateFile {
            schema_version: 1,
            profiles: BTreeMap::new(),
        })
}

pub fn save_state_file(path: &Path, state: &StatusLineStateFile) -> Result<(), String> {
    let mut next = state.clone();
    next.schema_version = 1;
    let contents = serde_json::to_string_pretty(&next)
        .map_err(|error| format!("statusLine 상태를 직렬화할 수 없습니다: {error}"))?;
    write_file_atomically(path, contents.as_bytes())
}

/// Restores a single managed Claude `settings.json` file using surgical minimal-span edits:
/// - Exact match with `installed_command`: restore original literal/remove inserted slice/file.
/// - Bridge form with modified inner command: peel only QuotaPacer's bridge layer.
/// - Nested / external / displaced: do not touch the file.
/// - Structurally ambiguous (e.g. duplicate `statusLine` or `command` keys): refuse without writing.
pub fn restore_managed_profile_file(
    record: &ManagedProfileRecord,
) -> Result<RestoreOutcome, String> {
    let settings_path = Path::new(&record.profile_path);
    if !settings_path.is_file() {
        return Ok(RestoreOutcome::SkippedMissingFile);
    }
    let raw_bytes = fs::read(settings_path)
        .map_err(|error| format!("설정 파일을 읽을 수 없습니다: {error}"))?;
    let plan = plan_statusline_restore(&raw_bytes, Some(record))?;
    if plan.outcome == RestoreOutcome::SkippedNotOwned {
        return Ok(RestoreOutcome::SkippedNotOwned);
    }
    match plan.action {
        RestoreAction::WriteBytes(next_bytes) => {
            write_file_atomically(settings_path, &next_bytes)?;
        }
        RestoreAction::RemoveFile => {
            fs::remove_file(settings_path)
                .map_err(|error| format!("생성된 설정 파일을 삭제할 수 없습니다: {error}"))?;
        }
    }
    Ok(plan.outcome)
}

/// Executes `statusline --restore-all` (used by NSIS uninstall hook and tests).
/// Returns `(restored_count, skipped_count)`.
pub fn restore_all_managed_profiles(state_path: &Path) -> Result<(usize, usize), String> {
    if !state_path.is_file() {
        return Ok((0, 0));
    }
    let mut state = load_state_file(state_path);
    let mut restored = 0usize;
    let mut skipped = 0usize;
    let keys: Vec<String> = state.profiles.keys().cloned().collect();
    for key in keys {
        if let Some(record) = state.profiles.get(&key).cloned() {
            match restore_managed_profile_file(&record) {
                Ok(RestoreOutcome::RestoredExact | RestoreOutcome::PeeledBridgeLayer) => {
                    restored += 1;
                    state.profiles.remove(&key);
                }
                Ok(RestoreOutcome::SkippedMissingFile) => {
                    skipped += 1;
                    state.profiles.remove(&key);
                }
                Ok(RestoreOutcome::SkippedNotOwned) | Err(_) => {
                    skipped += 1;
                }
            }
        }
    }
    let _ = save_state_file(state_path, &state);
    Ok((restored, skipped))
}

pub fn write_file_atomically(path: &Path, contents: &[u8]) -> Result<(), String> {
    if path.is_dir() {
        return Err(format!("대상 경로가 디렉터리입니다: {}", path.display()));
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| format!("폴더를 만들 수 없습니다: {error}"))?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let nonce = ATOMIC_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = path.with_file_name(format!(".{file_name}.{}.{nonce}.tmp", std::process::id()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("임시 파일을 쓸 수 없습니다: {error}"));
    }
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("파일을 저장할 수 없습니다: {error}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_round_trips_shell_commands_without_slash_plus_or_padding() {
        let samples = [
            r#"node "C:\Program Files\My Tool\status.js" --flag=1 && echo "ok" | tr a-z A-Z"#,
            r#"FOO="bar baz" sh -c 'printf "%s\n%s\n" "$FOO" "line 2"'"#,
            "/usr/local/bin/statusline --emoji 🔥 --unicode 한글",
            "a",
            "ab",
            "abc",
            "abcd",
            "\u{00fb}\u{00ff}\u{00fe}",
        ];
        for sample in samples {
            let encoded = encode_base64url(sample.as_bytes());
            assert!(
                !encoded.contains(['/', '+', '=']),
                "encoded value contained forbidden char: {encoded}"
            );
            let decoded = decode_base64url(&encoded).unwrap();
            assert_eq!(String::from_utf8(decoded).unwrap(), sample);
        }
        assert!(decode_base64url("abc=").is_none());
        assert!(decode_base64url("a").is_none());
    }

    #[test]
    fn bridge_command_parser_distinguishes_exact_from_nested() {
        let chain = build_chain_command(
            "C:/Users/TEST/AppData/Local/QuotaPacer/bin/quotapacer-bridge.exe",
            r#"FOO=1 node "C:\my tool\status.js" && echo done"#,
        );
        let parsed = parse_bridge_command(&chain).unwrap();
        assert_eq!(
            parsed.original_command(),
            Some(r#"FOO=1 node "C:\my tool\status.js" && echo done"#)
        );
        assert!(contains_bridge_invocation(&chain));

        let sink = build_sink_command("/home/user/.local/share/QuotaPacer/bin/quotapacer-bridge");
        assert!(matches!(
            parse_bridge_command(&sink),
            Some(BridgeCommandKind::Sink { .. })
        ));

        // Wrapped by another tool -> parse_bridge_command is None, contains_bridge_invocation is true.
        let nested = format!("other-wrapper && {chain}");
        assert!(parse_bridge_command(&nested).is_none());
        assert!(contains_bridge_invocation(&nested));
    }

    #[test]
    fn ipc_message_validation_rejects_invalid_schema_and_oversized_payloads() {
        let valid = BridgeStatusLineMessage {
            schema_version: IPC_SCHEMA_VERSION,
            bridge_version: "0.1.0".to_string(),
            config_dir: "C:/Users/test/.claude".to_string(),
            observed_at: 1_764_385_200,
            five_hour: Some(BridgeRateLimitWindow {
                used_percentage: 42.5,
                resets_at: Some(1_764_390_000),
            }),
            seven_day: None,
        };
        let bytes = serde_json::to_vec(&valid).unwrap();
        assert_eq!(
            BridgeStatusLineMessage::from_bytes(&bytes),
            Some(valid.clone())
        );

        // Wrong schema version
        let wrong_schema = BridgeStatusLineMessage {
            schema_version: 99,
            ..valid.clone()
        };
        assert!(
            BridgeStatusLineMessage::from_bytes(&serde_json::to_vec(&wrong_schema).unwrap())
                .is_none()
        );

        // Out-of-range percentage
        let out_of_range = BridgeStatusLineMessage {
            five_hour: Some(BridgeRateLimitWindow {
                used_percentage: 120.0,
                resets_at: None,
            }),
            ..valid.clone()
        };
        assert!(
            BridgeStatusLineMessage::from_bytes(&serde_json::to_vec(&out_of_range).unwrap())
                .is_none()
        );

        // Empty windows
        let empty = BridgeStatusLineMessage {
            five_hour: None,
            seven_day: None,
            ..valid
        };
        assert!(
            BridgeStatusLineMessage::from_bytes(&serde_json::to_vec(&empty).unwrap()).is_none()
        );

        // Oversized payload
        let oversized = vec![b' '; MAX_IPC_MESSAGE_BYTES + 1];
        assert!(BridgeStatusLineMessage::from_bytes(&oversized).is_none());
    }

    #[test]
    fn json_format_detects_and_reproduces_bom_line_endings_indent_and_trailing_newline() {
        let cases: &[(&str, Vec<u8>, JsonFormat)] = &[
            (
                "2-space lf trailing",
                b"{\n  \"a\": 1,\n  \"b\": {\n    \"c\": true\n  }\n}\n".to_vec(),
                JsonFormat {
                    has_bom: false,
                    line_ending: JsonLineEnding::Lf,
                    indent: JsonIndent::Pretty("  ".to_string()),
                    trailing_newline: true,
                },
            ),
            (
                "2-space lf no trailing",
                b"{\n  \"a\": 1\n}".to_vec(),
                JsonFormat {
                    has_bom: false,
                    line_ending: JsonLineEnding::Lf,
                    indent: JsonIndent::Pretty("  ".to_string()),
                    trailing_newline: false,
                },
            ),
            (
                "4-space crlf trailing",
                b"{\r\n    \"a\": 1,\r\n    \"b\": [\r\n        1,\r\n        2\r\n    ]\r\n}\r\n"
                    .to_vec(),
                JsonFormat {
                    has_bom: false,
                    line_ending: JsonLineEnding::Crlf,
                    indent: JsonIndent::Pretty("    ".to_string()),
                    trailing_newline: true,
                },
            ),
            (
                "tab indent with bom",
                [
                    UTF8_BOM,
                    b"{\n\t\"a\": 1,\n\t\"b\": {\n\t\t\"c\": \"x\"\n\t}\n}\n",
                ]
                .concat(),
                JsonFormat {
                    has_bom: true,
                    line_ending: JsonLineEnding::Lf,
                    indent: JsonIndent::Pretty("\t".to_string()),
                    trailing_newline: true,
                },
            ),
            (
                "compact single-line",
                b"{\"a\":1,\"b\":\"two\"}".to_vec(),
                JsonFormat {
                    has_bom: false,
                    line_ending: JsonLineEnding::Lf,
                    indent: JsonIndent::Compact,
                    trailing_newline: false,
                },
            ),
        ];

        for (label, raw, expected_format) in cases {
            let detected = JsonFormat::detect(raw);
            assert_eq!(&detected, expected_format, "format mismatch for {label}");
            let _ = parse_json_bytes(raw).expect("should parse json with optional bom");
        }
    }
}
