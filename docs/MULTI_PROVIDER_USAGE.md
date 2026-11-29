# QuotaPacer 다중 Provider 사용량 추적 설계

## 문서 상태

이 문서는 QuotaPacer를 **Codex 전용에서 Codex·Claude Code·Antigravity 다중 provider로 확장**하기 위한 설계안입니다. 아직 **구현되지 않은 예정 기능**이며, 제품 경계·원칙과의 관계는 [PROJECT_DIRECTION](./PROJECT_DIRECTION.md)을 따릅니다. 구현이 진행되면 각 단계에서 소스·테스트가 최종 기준이 되고, 이 문서는 그에 맞춰 갱신합니다.

설계는 GPT-6.2-Sol·Gemini 4 Neon 에이전트와의 2라운드 토의와 Phase 0 로컬 실측으로 수렴한 결과입니다. 실측치는 2026-11-29 기준 로컬 환경(Windows 11, `codex`/`claude 2.1.332`/`agy 1.5.19`, Claude Team 플랜 계정)에서 확인했습니다.

## 1. 목표와 범위

- Codex에 더해 Claude Code와 Antigravity의 계정 사용 한도(rate-limit/quota)를 같은 오버레이에서 추적·표시하고, 가능한 창에 페이스 조절 기능을 적용한다.
- provider별 수집 방식과 응답 형태 차이를 Rust 어댑터에 격리하고, React UI는 정규화된 경계만 본다.
- Codex의 현재 동작·테스트·UX를 회귀 없이 보존한다.

비범위: provider CLI 번들링, 앱 내부 로그인, 결제·크레딧 구매, 공식 앱 위장 브랜딩. ([PROJECT_DIRECTION](./PROJECT_DIRECTION.md) 비목표 참조)

## 2. 데이터 소스

| Provider        | 1차 경로                                                             | 2차/보조                                         | 인증 경계                                                                             |
| --------------- | -------------------------------------------------------------------- | ------------------------------------------------ | ------------------------------------------------------------------------------------- |
| **Codex**       | `codex app-server --stdio` JSONL RPC (현행)                          | —                                                | 토큰 비접근, `account/read`는 유형 판별만                                             |
| **Claude Code** | **OAuth 사용량 API** `GET https://api.anthropic.com/api/oauth/usage` | statusLine 브리지(세션 중 실시간·OAuth-off 모드) | 로컬 OAuth 토큰을 조회 때마다 읽어 Anthropic에만 전송(사용자 옵트인, 저장·갱신 안 함) |
| **Antigravity** | `agy -p "/usage" --output-format json` 단발 폴링                     | —                                                | 기존 CLI 로그인에 위임                                                                |

### 2.1 Claude Code — OAuth 기본 경로

- 요청: `GET https://api.anthropic.com/api/oauth/usage`, 헤더 `anthropic-beta: oauth-2025-04-20`, `Authorization: Bearer <token>`.
- 토큰 출처: Windows·Linux는 `$CLAUDE_CONFIG_DIR`(없으면 `~/.claude`)의 `.credentials.json`에서 `claudeAiOauth.accessToken`, macOS는 Keychain. **조회할 때마다 읽고 메모리에서만 사용하며 저장·로그에 남기지 않고 스스로 갱신하지 않는다.**
- **User-Agent: `claude-cli` 형식 고정 문자열을 사용**(예: `claude-cli/2.1.332 (external, quotapacer)`). Phase 0에서 정직한 값(`QuotaPacer/0.1.0`)·Orca식(`claude-code/2.1.0`)·CLI 형식 모두 200으로 UA 필터링이 없음을 확인했으나(기록 보존), Orca와 동일한 방식을 채택한다. UA는 Claude 어댑터 상수로 격리해 정책 변경 시 한 곳만 바꾼다.
- 오류: 401·403은 마지막 값을 유지하고 "다음 Claude 실행 때 갱신" 상태로 표시(스스로 토큰 갱신 금지). 429는 `Retry-After`를 존중하고 그동안 2차(statusLine) 값으로 대체.
- 폴링 주기: 기본 5분, statusLine live 값이 신선한 동안 15분으로 완화해 429 위험을 줄인다.
- **배경**: Orca(1.4.280)도 이 OAuth 경로를 Claude 사용량의 기본 수집 수단으로 사용한다(`credentialSource: credentials-file`). 사용자는 Orca와 동일한 수준의 정책 위험을 수용하기로 결정했다. 단, Orca와 달리 ⑴ 토큰을 직접 갱신하지 않고 ⑵ (설계상 선택지였던) 정직한 UA 사용 가능성을 확인해 두되 Orca식 고정을 택한다.

### 2.2 Claude Code — statusLine 2차 경로

- OAuth를 끈 프라이버시 모드, 그리고 세션 중 분 단위 실시간 보강에 사용한다.
- 작은 Rust 헬퍼 `quotapacer-bridge`를 Tauri sidecar로 배포하고, 기존 statusLine 명령을 `quotapacer-bridge --wrap -- <원래 명령>`으로 감싼다. 헬퍼는 stdin의 `rate_limits` 필드만 뽑아 현재 사용자 전용 named pipe(Windows)·Unix socket으로 보내고, 원래 명령의 stdin·stdout·종료 코드를 그대로 보존한다. 화면 출력은 하지 않는다.
- 설치: 기존 statusLine이 없으면 단독 설치, 있으면(이 머신은 Orca 스크립트) `--wrap`으로 체이닝. `~/.claude/settings.json`은 백업 후 원자적으로 쓰고 "연결 해제" 시 원복한다. 사용자가 직접 바꾸면 다시 덮어쓰지 않고 "연결 끊김"으로 표시한다.
- **필드명 정규화 필수**: OAuth는 `utilization`, statusLine은 `used_percentage`로 같은 값을 다르게 부른다. statusLine의 `configDir`은 stdin JSON이 아니라 `CLAUDE_CONFIG_DIR` 환경변수에서 온다.

### 2.3 Antigravity — `/usage`

- `agy -p "/usage" --output-format json` 단발 실행, 90~180초 폴링, 단일 inflight 락, 타임아웃(참고: Phase 0에서 PowerShell 기준 ~3.3초, 내부 language_server 부팅 포함).
- 정상 호출은 `num_turns: 0`, `total_tokens: 0`으로 **에이전트 턴·quota를 소모하지 않는다**(changelog 1.1.11 명시, Phase 0 재확인).
- **주의**: `/usage` 인자를 POSIX 경로변환 셸(Git Bash/MSYS2)에 통과시키면 `C:/Program Files/Git/usage`로 변조되어 agy가 이를 프롬프트로 받아 실제 턴(~18k 토큰)을 소모한다. Tauri Rust `Command`는 argv 배열을 직접 전달하므로 안전하며, **셸을 거치지 않고 인자를 리터럴로 전달**해야 한다.

## 3. Phase 0 실측 결과

### 3.1 Claude OAuth 응답 (무해화, Team 플랜 계정)

최상위 37개 키 중 약 30개는 실험용 코드명(`tangelo`, `amber_gauge` 등) `null`이다. **모르는 필드는 전부 무시하는 관대한 파싱이 필수.** 실제 데이터는 아래에 있다.

```json
{
  "five_hour": {
    "utilization": 30.0,
    "resets_at": "2026-11-29T04:20:00Z",
    "limit_dollars": null
  },
  "seven_day": {
    "utilization": 29.0,
    "resets_at": "2026-12-02T21:00:00Z",
    "limit_dollars": null
  },
  "seven_day_opus": null,
  "seven_day_sonnet": null,
  "seven_day_oauth_apps": null,
  "limits": [
    {
      "kind": "session",
      "group": "session",
      "percent": 30,
      "severity": "normal",
      "resets_at": "2026-11-29T04:20:00Z",
      "scope": null,
      "is_active": true
    },
    {
      "kind": "weekly_all",
      "group": "weekly",
      "percent": 29,
      "severity": "normal",
      "resets_at": "2026-12-02T21:00:00Z",
      "scope": null,
      "is_active": false
    }
  ],
  "extra_usage": {
    "is_enabled": false,
    "monthly_limit": null,
    "used_credits": null,
    "credits_can_pay": "no"
  },
  "spend": {
    "used": { "amount_minor": 0, "currency": "USD", "exponent": 2 },
    "limit": null,
    "percent": 0,
    "enabled": false
  }
}
```

관측:

- **Team 플랜에서도 5시간·주간 값이 온다.** 2라운드 최우선 쟁점(N1, Team 공백)은 OAuth 경로로 해소됨. Orca의 독립 캐시값과 초 단위까지 일치해 진위 확인됨.
- 이 계정엔 모델별 주간 한도가 없다(`seven_day_opus/sonnet` = null, `limits[].scope` = null). 다른 플랜에서는 `limits[]`에 `scope.model`을 가진 원소가 올 수 있으므로 **모델 scope 창은 있을 때만 생성**한다.
- `utilization`은 0~100 실수. `five_hour`/`seven_day` 최상위 객체와 `limits[]` 배열은 사실상 같은 정보의 두 표현 — 기본 두 창은 `five_hour`/`seven_day`에서, 모델 scope 창은 `limits[]`에서 읽는다.
- `extra_usage`·`spend`는 크레딧·금액이므로 **기본 한도와 분리**(A7). v1 baseline quota로 쓰지 않는다.

### 3.2 Antigravity `/usage` 응답 (무해화)

```json
{
  "status": "SUCCESS",
  "num_turns": 0,
  "usage": { "total_tokens": 0 },
  "command": {
    "name": "usage",
    "data": {
      "description": "...",
      "groups": [
        {
          "name": "Gemini Models",
          "buckets": [
            {
              "id": "gemini-weekly",
              "window": "weekly",
              "remaining_fraction": 0.894,
              "reset_time": "2026-12-04T13:04:30Z"
            },
            {
              "id": "gemini-5h",
              "window": "5h",
              "remaining_fraction": 0.776,
              "reset_time": "2026-11-29T04:44:38Z"
            }
          ]
        },
        {
          "name": "Claude and GPT models",
          "buckets": [
            {
              "id": "3p-weekly",
              "window": "weekly",
              "remaining_fraction": 1,
              "reset_time": "1970-01-01T00:00:00Z"
            },
            {
              "id": "3p-5h",
              "window": "5h",
              "remaining_fraction": 1,
              "reset_time": "1970-01-01T00:00:00Z"
            }
          ]
        }
      ]
    }
  }
}
```

관측:

- **그룹 단위 한도.** `Gemini Models`와 `Claude and GPT models`(=Antigravity 안의 3rd-party 모델 한도, 사용자의 Codex·Claude 구독과 무관). 각 그룹에 weekly·5h 버킷.
- **`window` 기간 필드가 명시**(`"5h"`, `"weekly"`) → **D5 해소: 기간 추측 없이 기존 `pace.rs` 엔진 적용 가능.** `"5h"`→300분, `"weekly"`→10080분, 알 수 없는 값→`None`.
- 남은 양은 `remaining_fraction`(0~1). 리셋은 `reset_time`(RFC3339 UTC).
- **함정: 미사용 버킷은 `reset_time = "1970-01-01T00:00:00Z"`(epoch 0 sentinel)** + `description` 생략. `timestamp <= 0`은 반드시 `resets_at: None`으로 정규화(안 하면 "1970 리셋" 버그).
- 미확인: disabled/0% 소진 버킷의 wire 형태, 미로그인 시 exit code — Phase 1에서 가짜 CLI로 검증.

## 4. Rust 구조

### 4.1 모듈

```
src-tauri/src/
  lib.rs                 # Tauri 커맨드, 트레이/컨텍스트 메뉴, 창 크기/위치
  settings.rs            # 다중 provider 설정 + 레거시 마이그레이션
  usage.rs               # 정규화 도메인 모델(ProviderId, UsageWindow, UsageViewState)
  pace.rs                # provider 독립 페이스 계산·이력·알림
  usage_service.rs       # 다중 provider 서비스(워커 수명주기 + 상태 합성)
  provider/
    mod.rs               # ProviderAdapter trait, 공용 백오프/이벤트 루프
    cli_locator.rs       # codex.rs에서 추출한 크로스 플랫폼 CLI 탐지·래퍼 실행
    codex.rs             # 기존 codex.rs 이동 (app-server + Luna Reserve 격리)
    claude.rs            # OAuth 사용량 폴러 + statusLine 브리지 수신기
    antigravity.rs       # agy 탐지 + /usage 폴러
```

### 4.2 `ProviderAdapter`

Codex는 영속 양방향 RPC(push+poll), Claude는 OAuth 폴링+passive 브리지, Antigravity는 단발 폴링으로 통신 모델이 다르다. 공통 메서드를 억지로 맞추지 않고 수명주기 기반 trait으로 둔다.

```rust
trait ProviderAdapter: Send + Sync + 'static {
    fn id(&self) -> ProviderId;
    fn resolve_executable(&self, explicit: Option<&Path>) -> Result<PathBuf, ProviderFailure>;
    fn inspect_cli(&self, explicit: Option<PathBuf>) -> Result<CliInfo, String>;
    fn run(&self, ctx: ProviderRunContext);   // 전용 워커 본문. 설정 스냅샷·수명주기 명령·정규화 전송 채널 주입
}
```

- `usage_service.rs`가 활성 provider마다 독립 스레드를 띄우고, 비활성 provider는 스레드를 띄우지 않는다. 한 provider의 CLI 지연·백오프가 다른 provider 갱신을 지연시키지 않는다.
- 집계기 하나가 provider별 상태의 단일 writer다. update의 provider·설정 세대·revision을 검사해 경로 교체·비활성화 후 늦게 온 결과를 버린다.
- CLI 탐지(`cli_locator.rs`): 설정 경로 → provider별 환경변수(`CODEX_CLI_PATH`/`CLAUDE_CLI_PATH`/`AGY_CLI_PATH`) → `PATH` → OS 보조 탐지 → provider별 기본 설치 경로(`%LOCALAPPDATA%\agy\bin\agy.exe`, `%USERPROFILE%\.local\bin\claude.exe`). 기존 Codex의 `.cmd`/`.bat`/`.ps1` 래핑과 `CREATE_NO_WINDOW`를 재사용.

### 4.3 window id 네임스페이스와 마이그레이션

- 형식: `<provider>/<provider_local_id>` (슬래시 구분). 첫 슬래시만 provider 경계로 취급해 기존 Codex의 `{map_id}:{slot}` suffix(`codex:primary`)를 그대로 보존.
  - 예: `codex/codex:primary`, `claude_code/five_hour`, `antigravity/gemini-5h`
- `settings.json`·`pace-history.json`에 스키마 버전 부여. 버전 없는 v1은 모든 sample·alert의 `windowId`에 `codex/`를 정확히 1회 붙여 v2로 승격(`codex:primary`→`codex/codex:primary`). 접두어 문자열이 아니라 **명시적 버전 필드**로 판별한다.
- 기존 `codexExecutable`은 로드 시 `providers.codex.executablePath`로 승격. 신규 두 provider는 기본 `enabled: false`(opt-in)로 둬 미설치 CLI 오류 화면이 갑자기 뜨지 않게 한다.

### 4.4 Luna Reserve 격리

`gpt-reserve` 판별과 "일반 창 0% + Reserve>0% → 활성 추론"을 `provider/codex.rs`로 완전히 옮긴다. 코어 `usage.rs`에는 일반화된 `UsageWindowRole::{Regular, FallbackReserve}`와 `ProviderUsageState.fallback_active`만 둔다. `pace.rs`는 `role == FallbackReserve`만 보고 이력·예측·알림에서 제외한다.

## 5. 정규화 타입

YAGNI 기준으로 합의한 최소 집합(2라운드 D4). Rust serde camelCase ↔ TS.

```rust
enum ProviderId { Codex, ClaudeCode, Antigravity }
enum ConnectionState {
    Disabled, Starting, WaitingForSession, Ready, Stale, NoLimits,
    CliMissing, CliUnsupported, LoginRequired, UnsupportedAuth, UnsupportedPlan, Error,
}
enum UsageWindowRole { Regular, FallbackReserve }
enum ScopeKind { Account, ModelGroup, Model }
enum Freshness { Confirmed, SessionReported, Stale }

struct UsageWindow {
    id: String,                         // "<provider>/<local_id>"
    provider: ProviderId,
    scope: ScopeKind,
    scope_label: Option<String>,        // "Gemini", "Claude & GPT", "Luna Reserve" 등
    role: UsageWindowRole,
    used_percent: Option<f64>,          // 0.0..=100.0, 측정 불가 시 None
    remaining_percent: Option<f64>,     // 100.0 - used_percent
    window_duration_mins: Option<i64>,  // 추측 금지. 모르면 None
    resets_at: Option<i64>,             // Unix seconds. sentinel(<=0)은 None
    freshness: Freshness,
    observed_at: Option<i64>,           // 서버/능동조회 시각. statusLine은 None 가능
}
struct ProviderUsageState {
    provider: ProviderId,
    enabled: bool,
    connection: ConnectionState,
    windows: Vec<UsageWindow>,
    fallback_active: bool,
    featured_window_id: Option<String>,
    last_successful_at: Option<i64>,
    issue_code: Option<UsageIssueCode>, // i18n 가능한 내부 코드
    error_message: Option<String>,
}
struct UsageViewState { revision: u64, providers: Vec<ProviderUsageState> }
```

- `PaceViewState`에는 `updated_at_by_provider: HashMap<ProviderId, i64>`를 둬, 한 provider의 새 관측이 다른 provider의 카운트다운·상태를 움직이지 않게 한다.
- 정규 스냅샷의 명시적 빈 결과만 `NoLimits`. 불완전 관측에서 빠진 창을 0%/100%로 만들지 않는다. 만료(`resets_at` 경과)·sentinel은 현행 대표·페이스에서 제외.
- 정밀도는 f64 보존, 표시만 반올림. Codex의 정수 0~100 클램프는 유지. NaN·범위 이탈 값은 해당 필드/창만 거부.

### 5.1 provider별 매핑 요약

- **Codex**: 현행 그대로. 창에 `codex/` 접두어, role은 Reserve 판별로 결정.
- **Claude**: `five_hour`→scope Account·300분, `seven_day`→10080분, `used_percent = utilization`(또는 statusLine `used_percentage`). `limits[]`에 `scope.model`이 있으면 Model scope 주간 창 추가. `extra_usage`/`spend`는 baseline 제외.
- **Antigravity**: `groups[].buckets[]`→scope ModelGroup(`scope_label = group.name`), `id = antigravity/<bucket.id>`, `remaining_percent = remaining_fraction*100`, `window "5h"/"weekly"`→분, `reset_time`→epoch(sentinel→None).

## 6. UI/UX

- 헤더 제목 `Codex Pace` → **`QuotaPacer`**.
- **Small(152×56)·Middle(280×72)**: 사용자가 고른 provider 하나만 고정 표시, 자동 전환 없음. 전환은 `⋯`·우클릭·트레이·키보드. 다른 활성 provider에 **확정된 소진 위험**이 있으면 Middle 구석에 **클릭 불가 경고점 1개**(tooltip/aria-label로 provider 식별)만 표시 — 드래그 우선과 충돌하지 않도록 클릭 핸들러를 두지 않는다.
- **Large(360px 폭)**: 활성 provider ≥2일 때만 헤더 아래 필터 바(`전체 | Codex | Claude | AGY`, 32px)와 provider별 섹션 헤더(28px, provider명+최신성)를 노출. 1개면 기존 밀도 유지. 높이 = 외곽16 + 헤더48 + 필터(0|32) + 섹션(28×N) + 행 합, **최대 520px**(모니터 작업영역도 상한), 초과 시 내부 스크롤. 행 높이: 단기 80, 장기 176, 표시전용 56, 폴백 48/56, 소진 44, 오류/대기 배너 52.
- **Rust `overlay_dimensions`와 React 행 분류를 하나의 layout projection으로 공유**해 높이 드리프트를 막는다(현재 두 곳에 중복).
- **설정 창**: "서비스 연결" 섹션 — provider별 활성화 스위치, 상태 배지(탐지됨+버전/미설치/로그인 필요/세션 대기/플랜 미지원), 실행 파일 경로 선택·자동 탐지 복귀. Claude는 OAuth 옵트인 동의와 statusLine 연결 안내, Antigravity는 CLI 로그인 안내. 저장 성공 후에만 워커 활성/재시작 적용.
- **트레이·컨텍스트 메뉴**: `표시 대상 ▸`(자동+provider 목록), `새로고침`은 활성 provider 병렬.

## 7. Pace 일반화

- 그대로 일반화: 5분 간격 샘플, 25시간 보존, 동일 `window_id`+`resets_at` ±5분 = 동일 세대, 단기(5h) 추세·소진, 7일 요일 배분, ≥24h 선형 권장선, 60초 2회 확인 알림.
- 기간이 명시되고 리셋·유효 관측 시각이 있는 창만 엔진 공유. Antigravity 5h/weekly는 `window` 필드로 자격 충족.
- 기간 미상·amount only·비활성·sentinel·크레딧·Reserve는 표시 전용.
- **Claude OAuth 값은 "값이 그대로"인 경우도 표본으로 쓸 수 있다**(능동 조회라 서버 관측이 매번 일어남) → Claude도 Codex와 같은 예측·OS 알림 적용 가능. 반면 statusLine 단독(OAuth-off) 값은 같은 payload 재전송과 실제 무사용을 구분할 수 없으므로, 그 모드에서는 잔량·리셋만 표시하고 확정 예측·OS 알림은 유보(`observed_at`/freshness로 구분).
- 샘플 정밀도는 f64. 기존 정수 `pace-history.json`은 serde가 f64로 역직렬화해 하위 호환.

## 8. OS 알림

- 기존 전역 `osNotificationsEnabled`는 `providers.codex.notificationsEnabled`로 승계. 신규 provider는 기본 꺼짐(개별 opt-in).
- 같은 provider의 신선한 한 업데이트에서 여러 창이 동시에 확정 경고하면 1건으로 묶어 발송(`QuotaPacer · AGY 2개 한도 경고 (Gemini 외 1개)`). 다른 provider 이벤트를 기다리는 전역 묶음은 없음.
- dedupe는 개별 창/리셋 세대/경고 종류 단위 유지. OS 권한·요일 가중치는 공통.

## 9. 결정 사항

**확정(사용자 결정 완료)**

- Claude는 OAuth를 기본 수집 경로로 하고, Orca와 동일한 수준의 정책 위험을 수용한다.
- User-Agent는 Orca처럼 `claude-cli` 형식 고정 문자열을 사용한다.
- Antigravity는 공식 `/usage`를 사용하고 비공식 내부 경로는 쓰지 않는다.

**미결정(별도 확정 필요)**

- 앱이 Codex 없이도(다른 provider만으로) 동작하도록 "Codex CLI 필수" 원칙을 완화할지. 현재 제안은 Codex 기본 활성·신규 opt-in이며, Codex 미연결과 다른 provider 사용 가능 여부를 분리하는 방향.
- statusLine 2차 경로를 v1에 포함할지, 후속으로 미룰지(OAuth가 Team 포함 커버하므로 보류 가능).
- Claude 모델별 주간 한도·`extra_usage`/`spend`(크레딧)의 표시 범위.

## 10. 구현 단계

- **Phase 0 (완료)**: Claude OAuth 응답·UA 필터·Team 반환 확인, Antigravity `/usage` 스키마·기간 필드·턴 미소비 확인. fixture 확보.
- **Phase 1 — Rust 코어 + Codex 동등성**: provider 모듈·`usage_service`·공통 타입·`revision`, window id 네임스페이스, Luna Reserve 격리, settings/pace-history 마이그레이션. 기존 Codex 테스트 전부 통과 + v1→v2 이력/레거시 경로 승격 테스트.
- **Phase 2 — Antigravity + 다중 provider UI**: `antigravity.rs`(가짜 CLI로 argv·버전·stdout/stderr·타임아웃·sentinel·누락 필드), `types.ts`/`App.tsx`/`SettingsApp.tsx`/`lib.rs`(헤더·대표 창·필터·섹션·높이 공유·트레이·설정). Vitest로 1/2/3 provider 조합·오류 격리·높이 키.
- **Phase 3 — Claude**: `claude.rs` OAuth 폴러(401/403/429 처리, 관대한 파싱, UA 상수), `claude auth status --json`은 로그인·유형 판별에만 저빈도 사용(email·org 미저장). statusLine 브리지는 미결정에 따라 포함/보류. 가짜 응답 fixture 테스트.
- **Phase 4 — 통합 검증**: typecheck·lint·test·rustfmt·clippy, Win/mac/Linux 수동 QA(동시 연결·드래그·투명도·트레이·OS 알림·다중 모니터), 문서 갱신.

## 11. 위험과 미확인

- **비공식·변동 스키마**: Claude OAuth·Antigravity 응답은 비공식/변동 가능. 관대한 파싱(모르는 필드 무시, 일부 창 실패 시 나머지 유지)+fixture 회귀로 방어. UA 필터 부재는 현재 동작이므로 429 백오프와 긴 주기 유지.
- **외부 statusLine 충돌**: 이 머신은 Orca가 statusLine을 소유. `--wrap`은 Orca 매처상 "user"로 분류되어 덮어쓰이지 않음(번들 코드 확인). 단 Orca 업그레이드로 자기 스크립트 자동 갱신이 막힐 수 있고, 래퍼는 환경변수·stdin을 100% 투명 전달해야 함. settings 변경 감지로 "연결 끊김" 안내.
- **`agy` 단발 실행 부하**: 매 호출마다 language_server 기동 → 폴링 90~180초, 단일 inflight, 타임아웃.
- **계정 전환**: 계정 ID를 읽지 않으므로 같은 CLI 내부 계정 전환을 항상 자동 감지할 수 없음. 경로/프로파일 변경·사용자 "이력 초기화"에서 세대를 끊음.
- **미확인(Phase 1에서)**: Antigravity disabled/0% 버킷 형태·미로그인 exit code, Claude Team statusLine `rate_limits` 수신 여부.
