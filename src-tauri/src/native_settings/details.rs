use super::model::{Model, StatusLineAction};
use crate::native_overlay::painter::{DANGER, SAFE, TEXT_2, WARN};
use crate::settings::EditableProviderSettings;
use crate::statusline::{managed::BlockedReason, StatusLineProfileView, StatusLineStatus};
use crate::usage::{ConnectionState, ProviderId, UsageIssueCode};
use crate::ProviderDiscoveryInfo;
use quotapacer_bridge_protocol::StatusLineIpcIssue;

pub fn provider_badge(
    model: &Model,
    draft: &EditableProviderSettings,
    probe: Option<&ProviderDiscoveryInfo>,
) -> (String, [u8; 4]) {
    let text = |ko, en| model.text(ko, en);
    let inspected = model.inspected_versions.get(&draft.provider);
    let version = inspected.or_else(|| probe.and_then(|info| info.version.as_ref()));
    let detected = || {
        let label = text("탐지됨", "Detected");
        (
            version.map_or_else(|| label.into(), |version| format!("{label} · {version}")),
            SAFE,
        )
    };
    let badge = if !draft.enabled {
        (text("꺼짐", "Off"), TEXT_2)
    } else if draft.provider == ProviderId::ClaudeCode && !draft.oauth_consent {
        if let Some(profile) = model
            .profiles
            .iter()
            .find(|p| p.status == StatusLineStatus::Connected && p.ipc_issue.is_none())
        {
            if profile.last_received_at.is_some() {
                (text("세션 연동 중", "Session linked"), SAFE)
            } else {
                (text("세션 수신 대기", "Waiting for session"), TEXT_2)
            }
        } else {
            (text("조회 방식 선택", "Choose access"), TEXT_2)
        }
    } else if let Some(info) = probe.filter(|_| {
        model.saved_provider(draft.provider).is_some_and(|saved| {
            saved.enabled
                && saved.executable_path == draft.executable_path
                && saved.oauth_consent == draft.oauth_consent
        })
    }) {
        match info.connection {
            ConnectionState::Ready | ConnectionState::NoLimits => return detected(),
            ConnectionState::ConsentRequired => (text("동의 필요", "Consent required"), WARN),
            ConnectionState::Stale => (text("업데이트 지연", "Update delayed"), WARN),
            ConnectionState::LoginRequired => (text("로그인 필요", "Login required"), WARN),
            ConnectionState::UnsupportedAuth
                if info.issue_code == Some(UsageIssueCode::ApiKeyAuthUnsupported) =>
            {
                (text("API 키 인증", "API key auth"), WARN)
            }
            ConnectionState::UnsupportedAuth => {
                (text("지원하지 않는 인증", "Unsupported auth"), WARN)
            }
            ConnectionState::CliUnsupported => (text("미지원 버전", "Unsupported version"), DANGER),
            ConnectionState::CliMissing => (text("미설치", "Not installed"), DANGER),
            ConnectionState::Error => (text("오류", "Error"), DANGER),
            _ => return discovery_badge(model, probe, inspected.is_some(), detected),
        }
    } else {
        return discovery_badge(model, probe, inspected.is_some(), detected);
    };
    (badge.0.into(), badge.1)
}

fn discovery_badge(
    model: &Model,
    probe: Option<&ProviderDiscoveryInfo>,
    inspected: bool,
    detected: impl FnOnce() -> (String, [u8; 4]),
) -> (String, [u8; 4]) {
    if inspected || probe.is_some_and(|p| p.detected && p.compatible) {
        detected()
    } else if probe.is_some_and(|p| !p.detected) {
        (model.text("미설치", "Not installed").into(), DANGER)
    } else {
        (model.text("확인 중", "Checking").into(), TEXT_2)
    }
}

pub fn sort_scopes(scopes: &mut Vec<String>) {
    scopes.retain(|scope| !scope.is_empty());
    scopes.sort_by_cached_key(|scope| (scope.to_lowercase(), scope.clone()));
    scopes.dedup();
}

pub struct Scope {
    pub name: String,
    pub observed: bool,
    pub visible: bool,
    pub locked: bool,
}

pub fn scopes(
    model: &Model,
    draft: &EditableProviderSettings,
    probe: Option<&ProviderDiscoveryInfo>,
) -> Vec<Scope> {
    let observed = probe
        .map(|info| info.available_scopes.as_slice())
        .unwrap_or_default();
    let saved = model
        .saved_provider(draft.provider)
        .map(|entry| entry.hidden_scopes.as_slice())
        .unwrap_or_default();
    let hidden = &draft.hidden_scopes;
    let has_base = probe.is_some_and(|info| info.has_base_windows);
    let mut names = observed
        .iter()
        .chain(saved)
        .chain(hidden)
        .cloned()
        .collect::<Vec<_>>();
    sort_scopes(&mut names);
    if names.len() < 2 && !has_base && saved.is_empty() && hidden.is_empty() {
        return Vec::new();
    }
    let visible_count = observed
        .iter()
        .filter(|name| !hidden.contains(name))
        .count();
    names
        .into_iter()
        .map(|name| {
            let observed = observed.contains(&name);
            let visible = !hidden.contains(&name);
            Scope {
                name,
                observed,
                visible,
                locked: observed && visible && !has_base && visible_count <= 1,
            }
        })
        .collect()
}

pub fn status_badge(model: &Model, status: StatusLineStatus) -> (&'static str, [u8; 4]) {
    let (ko, en, tone) = match status {
        StatusLineStatus::Connected => ("연결됨", "Connected", SAFE),
        StatusLineStatus::ConnectedStale => ("경로 갱신 필요", "Needs path update", WARN),
        StatusLineStatus::Nested => ("중첩 연결됨", "Nested", SAFE),
        StatusLineStatus::External => ("외부 명령 있음", "External command", TEXT_2),
        StatusLineStatus::Displaced => ("다른 도구가 변경함", "Changed by another tool", WARN),
        StatusLineStatus::Blocked => ("정책·설정으로 차단됨", "Blocked by policy", DANGER),
        StatusLineStatus::Absent => ("미연결", "Not connected", TEXT_2),
    };
    (model.text(ko, en), tone)
}

pub fn status_actions(status: StatusLineStatus) -> &'static [StatusLineAction] {
    use StatusLineAction as Action;
    match status {
        StatusLineStatus::Absent | StatusLineStatus::External => &[Action::Connect],
        StatusLineStatus::Displaced => &[Action::Reconnect],
        StatusLineStatus::ConnectedStale => &[Action::Reconnect, Action::Disconnect],
        StatusLineStatus::Connected => &[Action::Disconnect],
        _ => &[],
    }
}

pub fn status_guidance(model: &Model, profile: &StatusLineProfileView) -> Option<&'static str> {
    let (ko, en) = match profile.status {
        StatusLineStatus::Blocked => match profile.blocked_reason {
            Some(BlockedReason::AllowManagedHooksOnly) => (
                "관리자 정책(allowManagedHooksOnly)으로 사용자 statusLine이 비활성화되어 있습니다. OAuth 사용량 조회를 이용하거나 관리자에게 문의하세요.",
                "User statusLine is disabled by managed policy (allowManagedHooksOnly). Use OAuth usage polling or contact your administrator."),
            Some(BlockedReason::ManagedStatusLine) => (
                "관리자 정책에 managed statusLine이 설정되어 사용자 설정을 연결할 수 없습니다. OAuth 사용량 조회를 이용하세요.",
                "A managed statusLine policy overrides user settings, so connecting is disabled. Use OAuth usage polling instead."),
            Some(BlockedReason::DisableAllHooks) => (
                "disableAllHooks 설정이 켜져 있어 statusLine이 실행되지 않습니다. Claude 설정에서 disableAllHooks를 끄면 연결할 수 있습니다.",
                "statusLine does not run while disableAllHooks is enabled. Turn off disableAllHooks in Claude settings to connect."),
            _ => ("정책 또는 설정으로 statusLine이 비활성화되어 있습니다.", "statusLine is disabled by policy or configuration."),
        },
        StatusLineStatus::Displaced if profile.ping_pong_detected => (
            "24시간 이내에 다른 도구가 statusLine을 다시 변경했습니다. 충돌을 피하려면 다른 도구의 체이닝 기능을 사용하거나 OAuth만 사용하세요.",
            "Another tool replaced statusLine again within 24 hours. To avoid conflicts, use that tool's chaining feature or OAuth-only mode."),
        StatusLineStatus::Displaced => (
            "다른 도구가 statusLine을 변경했습니다. 자동 재연결하지 않으며, 원하면 [다시 연결]로 현재 외부 명령을 감쌀 수 있습니다.",
            "Another tool changed statusLine. QuotaPacer will not auto-reconnect; click Reconnect if you want to wrap the current command."),
        StatusLineStatus::Nested => (
            "다른 도구가 QuotaPacer 브리지를 감싸고 있습니다. 연결된 상태로 간주하며 설정 파일을 수정하지 않습니다.",
            "Another tool is wrapping QuotaPacer's bridge. It is treated as connected and the settings file will not be modified."),
        _ => return None,
    };
    Some(model.text(ko, en))
}

pub fn ipc_message(model: &Model, issue: StatusLineIpcIssue) -> &'static str {
    let (ko, en) = match issue {
        StatusLineIpcIssue::SocketDirSymlink => (
            "statusLine 수신 폴더가 심볼릭 링크라 보안을 위해 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
            "Live statusLine receiving is disabled for security because the socket directory is a symbolic link. Other features such as OAuth polling continue to work."),
        StatusLineIpcIssue::SocketDirNotDirectory => (
            "statusLine 수신 폴더 경로에 일반 파일이 있어 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
            "Live statusLine receiving is disabled because a non-directory entry occupies the socket directory path. Other features such as OAuth polling continue to work."),
        StatusLineIpcIssue::SocketDirWrongOwner => (
            "statusLine 수신 폴더의 소유자가 현재 사용자와 달라 보안을 위해 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
            "Live statusLine receiving is disabled for security because the socket directory is not owned by the current user. Other features such as OAuth polling continue to work."),
        StatusLineIpcIssue::SocketDirInsecurePermissions => (
            "statusLine 수신 폴더 권한이 0700(현재 사용자 전용)이 아니어서 실시간 수신을 비활성화했습니다. 폴더 권한을 확인하거나 OAuth 조회를 이용하세요.",
            "Live statusLine receiving is disabled because the socket directory does not have 0700 (owner-only) permissions. Check directory permissions or use OAuth polling."),
        StatusLineIpcIssue::SocketPathNotOwnedSocket => (
            "statusLine 소켓 경로에 현재 사용자 소유의 소켓이 아닌 파일이 있어 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
            "Live statusLine receiving is disabled because the socket path is occupied by a file that is not an owned Unix socket. Other features such as OAuth polling continue to work."),
        StatusLineIpcIssue::ServerStartFailed => (
            "statusLine 실시간 수신 통로를 열지 못해 비활성화되었습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
            "Live statusLine receiving is disabled because the local IPC listener could not be started. Other features such as OAuth polling continue to work."),
    };
    model.text(ko, en)
}
