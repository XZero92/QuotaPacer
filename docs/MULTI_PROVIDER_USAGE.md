# QuotaPacer 다중 Provider 사용량 추적 설계

## 문서 상태

이 문서는 QuotaPacer를 **Codex 전용에서 Codex·Claude Code·Antigravity 다중 provider로 확장**하기 위한 설계안입니다. Phase 0~3이 모두 구현되었습니다(Codex provider 구조, Antigravity, 다중 provider UI·알림, Claude Code OAuth와 statusLine 브리지, §10). 아래 설계 중 구현에서 바뀐 부분은 해당 절에 반영했습니다. 제품 경계·원칙과의 관계는 [PROJECT_DIRECTION](./PROJECT_DIRECTION.md)을 따릅니다. 구현이 진행되면 각 단계에서 소스·테스트가 최종 기준이 되고, 이 문서는 그에 맞춰 갱신합니다.

설계는 GPT-6.2-Sol·Gemini 4 Neon 에이전트와의 2라운드 토의와 Phase 0 로컬 실측으로 수렴한 결과입니다. 실측치는 2026-11-29 기준 로컬 환경(Windows 11, `codex`/`claude 2.1.332`/`agy 1.5.19`, Claude Team 플랜 계정)에서 확인했습니다.

## 1. 목표와 범위

- Codex에 더해 Claude Code와 Antigravity의 계정 사용 한도(rate-limit/quota)를 같은 오버레이에서 추적·표시하고, 가능한 창에 페이스 조절 기능을 적용한다.
- provider별 수집 방식과 응답 형태 차이를 Rust 어댑터에 격리하고, React UI는 정규화된 경계만 본다.
- Codex의 현재 동작·테스트·UX를 회귀 없이 보존한다.

비범위: provider CLI 번들링, 앱 내부 로그인, 결제·크레딧 구매, 공식 앱 위장 브랜딩. ([PROJECT_DIRECTION](./PROJECT_DIRECTION.md) 비목표 참조)

## 2. 데이터 소스

| Provider        | 1차 경로                                                             | 2차/보조                                                               | 인증 경계                                                                             |
| --------------- | -------------------------------------------------------------------- | ---------------------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| **Codex**       | `codex app-server --stdio` JSONL RPC (현행)                          | —                                                                      | 토큰 비접근, `account/read`는 유형 판별만                                             |
| **Claude Code** | **OAuth 사용량 API** `GET https://api.anthropic.com/api/oauth/usage` | statusLine 브리지(v1 포함, 세션 중 실시간·OAuth-off 모드, 범용 체이닝) | 로컬 OAuth 토큰을 조회 때마다 읽어 Anthropic에만 전송(사용자 옵트인, 저장·갱신 안 함) |
| **Antigravity** | `agy -p "/usage" --output-format json` 단발 폴링                     | —                                                                      | 기존 CLI 로그인에 위임                                                                |

### 2.1 Claude Code — OAuth 기본 경로

- 요청: `GET https://api.anthropic.com/api/oauth/usage`, 헤더 `anthropic-beta: oauth-2025-04-20`, `Authorization: Bearer <token>`. Anthropic이 공개 문서로 제공하는 인터페이스가 아니므로 응답·동작이 예고 없이 바뀔 수 있다.
- 동의: 사용자가 사용량 조회에 동의하기 전에는 워커를 띄우지 않고 토큰 파일·Keychain에 접근하지 않는다(`ConnectionState::ConsentRequired`). 요청은 고정 엔드포인트로만 보내고 리다이렉트를 따르지 않는다.
- 토큰 출처: Windows·Linux는 `$CLAUDE_CONFIG_DIR`(없으면 `~/.claude`)의 `.credentials.json`에서 `claudeAiOauth.accessToken`, macOS는 Keychain. **조회할 때마다 읽고 메모리에서만 사용하며 저장·로그에 남기지 않고 스스로 갱신하지 않는다.**
- **User-Agent: `claude-cli` 형식 고정 문자열을 사용**(예: `claude-cli/2.1.332 (external, quotapacer)`). Phase 0에서 정직한 값(`QuotaPacer/0.1.0`)·Orca식(`claude-code/2.1.0`)·CLI 형식 모두 200으로 UA 필터링이 없음을 확인했으나(기록 보존), Orca와 동일한 방식을 채택한다. UA는 Claude 어댑터 상수로 격리해 정책 변경 시 한 곳만 바꾼다.
- 오류: 401·403은 마지막 값을 유지하고 "다음 Claude 실행 때 갱신" 상태로 표시(스스로 토큰 갱신 금지). 429는 `Retry-After`를 존중하고 그동안 2차(statusLine) 값으로 대체.
- 폴링 주기: 기본 5분, statusLine live 값이 신선한 동안 15분으로 완화해 429 위험을 줄인다.
- **배경**: Orca(1.4.280)도 이 OAuth 경로를 Claude 사용량의 기본 수집 수단으로 사용한다(`credentialSource: credentials-file`). 사용자는 Orca와 동일한 수준의 정책 위험을 수용하기로 결정했다. 단, Orca와 달리 ⑴ 토큰을 직접 갱신하지 않고 ⑵ (설계상 선택지였던) 정직한 UA 사용 가능성을 확인해 두되 Orca식 고정을 택한다.

### 2.2 Claude Code — statusLine 2차 경로 (v1 포함, 범용 체이닝)

역할: OAuth를 끈 프라이버시 모드의 유일한 소스, 그리고 세션 중 분 단위 실시간 보강. OAuth가 실패할 때 5분 이내 live 값으로 대체한다.

**설계 원칙: 특정 도구를 식별하지 않는다.** Orca든 ccstatusline 같은 statusLine 도구든 사용자 스크립트든, QuotaPacer가 아닌 statusLine은 모두 "외부 명령"으로 같은 규칙으로 다룬다. 판정 기준은 "외부 도구가 무엇인가"가 아니라 **"우리 브리지가 명령 안에 어떤 형태로 있는가"**다.

#### 2.2.1 근거가 된 Claude Code 동작 (공식 문서)

- statusLine 객체 필드: `type`(필수, `"command"`), `command`(필수), `padding`, `refreshInterval`(초, 최소 1), `hideVimModeIndicator`.
- 실행 셸: Windows는 **Git Bash가 있으면 Git Bash, 없으면 PowerShell**. macOS/Linux는 "셸에서 실행"으로만 문서화(예시는 Bash). stdin으로 JSON 한 번, stdout의 여러 줄을 그대로 표시.
- 갱신: 300ms 디바운스. 새 트리거가 오면 **실행 중인 스크립트를 취소**한다. 타임아웃은 문서화되지 않음.
- 스코프 우선순위: managed > `--settings` > 프로젝트 local > 프로젝트 > 사용자. 상위 스코프의 `statusLine`이 사용자 값을 대체한다(추론). `CLAUDE_CONFIG_DIR`은 사용자 설정 파일 위치를 옮긴다.
- 차단: 어느 스코프든 `disableAllHooks: true`이거나 managed `allowManagedHooksOnly`가 켜지면 사용자 statusLine은 실행되지 않는다.

#### 2.2.2 브리지 명령 형태

같은 명령 문자열이 Git Bash와 PowerShell 양쪽에서 해석돼야 하므로, 파이프·그룹 같은 셸 문법을 쓰지 않고 **브리지 실행 파일 단일 호출**로 만든다.

```
<bridge> statusline --chain <base64url(원래 명령)>   # 외부 명령이 있을 때
<bridge> statusline --sink                           # 외부 명령이 없을 때
```

- 원래 명령은 base64url(패딩 없음)로 인라인한다. ⑴ 따옴표·공백·`&&`·파이프·환경변수 할당이 들어간 어떤 명령도 인용 문제 없이 보존되고, ⑵ `/`로 시작하지 않아 Git Bash(MSYS2)의 경로 자동 변환을 피하며, ⑶ QuotaPacer 상태 파일이 사라져도 명령만으로 복원(디코딩)할 수 있다. 사람이 읽기 어려운 대신 설정 창에서 디코딩한 원래 명령을 보여준다.
- `<bridge>`는 앱 설치 경로와 무관한 사용자별 안정 경로(예: `%LOCALAPPDATA%\QuotaPacer\bin\quotapacer-bridge.exe`)에 복사해 두고 슬래시 경로로 쓴다. 경로에 공백이 있으면 두 셸에서 같은 형태로 해석되지 않으므로, 공백 없는 경로(Windows 8.3 짧은 경로 등)를 사용한다. **[Phase 3 검증]**

#### 2.2.3 브리지 실행 동작

1. stdin 전체를 상한(예: 1MB) 내에서 버퍼에 읽는다.
2. **원래 명령을 즉시 실행한다.** 이때 **브리지를 실행한 부모 셸 실행 파일**(Git Bash `bash.exe`, `powershell.exe`/`pwsh.exe`, `sh`/`bash` 등)을 재사용해 `-c`(PowerShell은 `-Command`)로 원래 명령을 넘긴다. Claude Code가 고른 셸을 추측하지 않고 그대로 따르므로 원래 명령의 의미가 바뀌지 않는다. 부모 셸을 알 수 없으면 플랫폼 기본값(Windows: Git Bash가 있으면 Git Bash, 없으면 PowerShell / Unix: `/bin/sh`)으로 대체한다. 구현은 부모 프로세스 체인을 최대 4단계까지 올라가며 셸을 찾는다. Windows PowerShell 5.1은 `-Command`에서 0이 아닌 네이티브 종료 코드를 1로 줄이므로, 원래 명령 뒤에 **줄을 바꿔** `if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }`를 붙여 원래 종료 코드를 보존한다(원래 명령이 주석으로 끝나도 안전). **[Phase 3 검증 완료, §10]**
3. 자식에게 버퍼를 바이트 그대로 stdin으로 넘기고, **stdout·stderr·환경변수·작업 디렉터리는 상속**한다. 자식 출력은 브리지를 거치지 않고 Claude Code로 바로 간다. 브리지 자신은 stdout에 아무것도 쓰지 않는다.
4. 병행해서 버퍼를 파싱하고, `rate_limits`가 있으면 허용 필드(`five_hour`/`seven_day`의 `used_percentage`·`resets_at`)와 `CLAUDE_CONFIG_DIR`(없으면 기본 경로), 브리지 버전만 현재 사용자 전용 named pipe(Windows)·Unix socket으로 보낸다. 연결 50ms·전체 100ms 상한, 실패 시 조용히 버린다. 자식 실행을 기다리게 하지 않는다.
5. 자식의 종료 코드로 종료한다. `--sink`면 파싱·전송 후 아무것도 출력하지 않고 0으로 종료한다.
6. Claude Code가 새 트리거로 브리지를 취소하면 자식도 함께 끝나야 한다. Windows는 Job Object(kill-on-close), Unix는 프로세스 그룹으로 자식을 묶는다.
7. 브리지는 패닉하지 않고, 파싱·전송 오류가 있어도 원래 명령 실행에는 영향을 주지 않는다(fail-open).

#### 2.2.4 상태 판정

관리 대상은 **사용자 스코프 설정 파일**뿐이다(기본 `~/.claude/settings.json`과 사용자가 등록한 `CLAUDE_CONFIG_DIR` 프로필별 `settings.json`). 프로젝트·managed 파일은 읽기만 하고 쓰지 않는다.

| 판정              | 조건                                                                                                     | 처리                                                                                 |
| ----------------- | -------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| `absent`          | `statusLine`이 없거나 `command`가 비어 있음                                                              | 연결 시 `--sink` 형태 설치                                                           |
| `connected`       | `command`가 현재 브리지 경로의 `statusline --chain/--sink` 형태와 정확히 일치                            | 정상                                                                                 |
| `connected-stale` | 우리 형태지만 브리지 경로·버전이 다름(재설치·경로 이동)                                                  | 같은 원래 명령을 유지한 채 현재 경로로 자동 복구(이전에 사용자가 동의한 파일에 한함) |
| `nested`          | 우리 브리지 호출이 명령 안에 있으나 전체 형태는 아님(다른 도구가 우리를 감쌈)                            | 연결된 것으로 보고 **건드리지 않음**                                                 |
| `external`        | 우리 브리지 흔적이 없음                                                                                  | 미연결. 사용자가 "연결"을 누르면 `--chain`으로 감쌈                                  |
| `displaced`       | 이전에 `connected`였는데 `external`로 바뀜                                                               | "다른 도구가 statusLine을 변경함" 표시. **자동으로 다시 감싸지 않음**                |
| `blocked`         | 유효 설정에 `disableAllHooks: true` 또는 managed `allowManagedHooksOnly`, 또는 managed `statusLine` 존재 | "정책·설정으로 statusLine이 비활성" 표시, 설치하지 않음                              |

- managed 설정은 OS별 경로(Windows `C:\Program Files\ClaudeCode\managed-settings.json`, macOS `/Library/Application Support/ClaudeCode/managed-settings.json`, Linux `/etc/claude-code/managed-settings.json`)와 `managed-settings.d/`를 읽어 판정한다.
- 프로젝트 스코프의 `statusLine`은 프로젝트를 모두 열거할 수 없으므로 사전 판정하지 않는다. 대신 프로필별 "마지막 statusLine 수신 시각"을 보여 주고, 특정 프로젝트에서 수신이 없을 수 있음을 안내한다. 이 경우에도 OAuth가 사용량을 계속 제공한다.

#### 2.2.5 쓰기·감시·해제

- **쓰기**: 사용자 동의(설정 창 "statusLine 연결") 후에만 쓴다. 첫 쓰기 전 원본을 QuotaPacer 앱 데이터 폴더에 백업한다. 읽기→수정→쓰기는 **쓰기 직전 파일 해시를 다시 비교**하고, 바뀌었으면 새로 읽어 한 번만 재판정한다. 임시 파일+원자적 교체로 쓴다.
- **최소 텍스트 편집**(실제 연결 QA 후 확정): JSON 전체를 다시 직렬화하지 않는다. 바이트 오프셋을 추적하는 스캐너(`bridge-protocol/src/json_edit.rs`)로 위치를 찾아 **`statusLine.command` 문자열 리터럴의 바이트 범위만** 바꾸고, 원래 리터럴 원문을 기록해 해제 때 이스케이프까지 그대로 되돌린다. `statusLine`이나 `command`가 없으면 주변 서식을 따른 조각 하나를 삽입하고 그 텍스트·위치를 기록해 해제 때 정확히 그 범위만 지운다. 파일이 없었다면 해제 때 파일을 지운다. 따라서 사용자가 손으로 편집한 서식(한 줄 배열, 빈 줄, `"key":value` 등)과 키 순서, `command` 외 필드(`padding`·`refreshInterval`·`hideVimModeIndicator`)가 그대로 남고, statusLine 외 변경이 없으면 해제 결과가 원본과 바이트 단위로 같다. 중복 키, 객체가 아닌 `statusLine`, 문자열이 아닌 `command`, 주석이 든 JSON처럼 위치가 모호하면 다시 직렬화하지 않고 **쓰기를 거부**한다.
- **감시**: 앱 시작 시와 설정 창을 열거나 연결 동작을 할 때 판정을 갱신한다. 주기 점검과 파일 변경 감지는 v1에 넣지 않았다. 설정 창이 열려 있는 동안에는 statusLine 수신·연결 상태 변화를 이벤트로 받아 즉시 갱신한다.
- **핑퐁 방지**: `displaced`는 자동 복구하지 않는다. 사용자가 "다시 연결"하면 그 시점의 외부 명령을 새 원래 명령으로 감싼다. 재연결 후 24시간 안에 다시 `displaced`가 되면, 다른 도구가 statusLine을 능동적으로 관리 중이라는 안내와 함께 그 도구의 체이닝 기능을 쓰거나 OAuth만 쓰도록 권한다.
- **해제**: 현재 명령이 우리가 기록한 설치 명령과 같으면 원래 명령(또는 `--sink`였다면 `statusLine` 제거)으로 정확히 되돌린다. 우리 형태이지만 내부 원래 명령이 바뀌었으면 우리 층만 벗긴다. `nested`·`external`·`displaced`면 쓰지 않고 사용자에게 알린다.
- **제거**: 언인스톨 훅(`installer-hooks.nsh`)에서 브리지의 `statusline --restore-all`로 모든 관리 대상 파일을 해제한다. 브리지 실행 파일이 사라진 채 명령만 남으면 statusLine 전체가 깨지므로, 앱 시작 시 경로를 점검해 `connected-stale` 복구를 수행한다.

#### 2.2.6 검증된 사례: Orca

이 머신은 Orca가 사용자 statusLine(`~/.orca/agent-hooks/claude-statusline.cmd`)을 소유한다. 범용 규칙상 `external`로 판정되어 `--chain`으로 감싼다. Orca의 관리 대상 판정은 자기 스크립트를 직접 호출하는 형태만 인정하므로(Orca 1.4.280 번들 코드 확인), 감싼 명령은 Orca에게 "사용자 명령"으로 보여 덮어쓰이거나 삭제되지 않는다. 브리지가 환경변수(`ORCA_PANE_KEY` 등)와 stdin을 그대로 넘기므로 Orca의 수집도 계속 동작한다. 단, 사용자 명령으로 분류되는 동안 Orca는 자기 스크립트를 자동 갱신하지 않는다.

#### 2.2.7 정규화

OAuth는 `utilization`, statusLine은 `used_percentage`로 같은 값을 다르게 부른다. statusLine의 계정 경로는 stdin JSON이 아니라 `CLAUDE_CONFIG_DIR` 환경변수에서 온다. 수신 측은 프로필 경로가 OAuth 대상 계정과 다르면 버린다.

### 2.3 Antigravity — `/usage`

- `agy -p "/usage" --output-format json` 단발 실행, 90~180초 폴링, 단일 inflight 락, 타임아웃(참고: Phase 0에서 PowerShell 기준 ~3.3초, 내부 language_server 부팅 포함).
- Windows에서 자동 업데이트 확인 프로세스가 `agy --version`을 새 콘솔로 실행하면서 터미널 창이 잠깐 나타났다. QuotaPacer는 버전 확인과 `/usage`를 실행하는 자식 프로세스에 `AGY_CLI_DISABLE_AUTO_UPDATE=true`를 설정한다. 사용자가 직접 실행한 `agy`는 평소처럼 업데이트를 확인한다.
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
- `extra_usage`·`spend`는 크레딧·금액이므로 **기본 한도와 분리**(A7). v1 baseline quota로 쓰지 않고, 금액 없이 상태 배지로만 표시한다(§3.3).

### 3.3 Claude 추가 사용량(크레딧) 배지

기본 한도(5시간·주간)를 모두 쓴 뒤 유료 크레딧으로 계속 사용하는 기능의 **상태만** 배지로 보여준다. 금액·통화·한도·비율은 읽지도 표시하지도 않는다.

| 배지           | 판정(관대한 파싱, 필드가 없으면 배지 없음)                         | 표시                                                                                             |
| -------------- | ------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------ |
| 없음           | `extra_usage.is_enabled != true`이고 지출 한도 전용 계정도 아님    | 아무것도 표시하지 않음(이 계정의 현재 상태)                                                      |
| `active`       | `extra_usage.is_enabled == true`이고 `spend_limit_reached != true` | "추가 사용량 켜짐". 기본 창이 0%이면 그 소진 행에 "추가 사용량으로 계속 사용 중(과금)" 부가 문구 |
| `limitReached` | `extra_usage.spend_limit_reached == true`                          | "추가 사용량 한도 도달"                                                                          |
| `spendManaged` | `five_hour`·`seven_day`가 모두 없고 `spend.enabled == true`        | 연결 상태 `NoLimits` 대신 "지출 한도로 관리되는 계정 · 상세는 Claude 설정에서 확인"              |

- 배지는 Large의 Claude 섹션 헤더(섹션이 없는 단일 provider 화면에서는 헤더 최신성 문구 옆)에 칩으로 붙이고, **행 높이를 바꾸지 않는다.** Small·Middle은 시각 요소 없이 접근성 설명에만 포함한다.
- Pace 이력·예측·OS 알림·디스크 저장 대상이 아니다.
- Antigravity의 AI 크레딧(`/credits`)은 v1에서 조회하지 않는다. Codex는 현행 유지.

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
    claude.rs            # OAuth 사용량 폴러 + statusLine 브리지 수신기(IPC)
    antigravity.rs       # agy 탐지 + /usage 폴러
  statusline/
    mod.rs               # 사용자 스코프 settings 판정·쓰기·감시·해제(§2.2.4~2.2.5)
    managed.rs           # managed 설정·disableAllHooks 등 차단 판정
src-tauri/bridge/        # 별도 바이너리 quotapacer-bridge (Tauri 런타임 미포함)
  main.rs                # statusline --chain/--sink/--restore-all, 부모 셸 재사용, IPC 송신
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
- 기존 `codexExecutable`은 로드 시 `providers.codex.executablePath`로 승격한다.

### 4.4 provider 독립성과 기본 활성 상태

provider는 서로 독립적이며, **Codex 없이 다른 provider만으로도 앱이 동작한다.** 어느 provider의 CLI 미설치·로그인 필요·오류도 앱 전체를 막지 않고 그 provider의 `ConnectionState`로만 표시한다.

**기본 활성 상태는 스캔이 먼저 정한다.** 다중 provider 버전을 처음 실행할 때(신규 설치와 기존 사용자 업그레이드 모두) 앱이 세 provider를 한 번 스캔하고, **발견한 provider는 켜고, 발견하지 못한 provider는 꺼 둔 채 사용자가 직접 켜게 한다.**

| provider    | "발견" 기준(§4.2 CLI 탐지 순서)                 | 발견 시                                      | 미발견 시 |
| ----------- | ----------------------------------------------- | -------------------------------------------- | --------- |
| Codex       | `codex` 실행 파일 탐지 + app-server 호환성 확인 | `enabled: true`                              | `false`   |
| Antigravity | `agy` 실행 파일 탐지                            | `enabled: true`                              | `false`   |
| Claude Code | `claude` 실행 파일 탐지                         | `enabled: true`, 단 상태는 `ConsentRequired` | `false`   |

- **Claude는 켜져도 동의 전에는 토큰을 읽지 않는다.** OAuth 토큰 조회는 사용자 옵트인 원칙([PROJECT_DIRECTION](./PROJECT_DIRECTION.md) 인증 정보 취급 원칙)을 따르므로, 탐지로 켜진 Claude는 `ConsentRequired` 상태로 시작하고 사용자가 한 번 동의(Large 섹션 상태 행 또는 설정 창)하면 조회를 시작한다. 동의 전까지 토큰 파일은 존재 여부도 확인하지 않는다.
- statusLine 브리지는 외부 설정 파일을 쓰므로 스캔으로 자동 설치하지 않는다. 사용자가 설정 창에서 "statusLine 연결"을 눌러야 한다(§2.2.5).
- 기존 사용자 업그레이드에서 저장된 Codex 실행 파일 경로(`codexExecutable`)가 있으면, 스캔 결과와 관계없이 Codex를 켠 상태로 유지한다(현재 동작 보존).
- 스캔은 **첫 실행에 한 번만** 활성 상태를 정한다. 이후 새로 설치된 CLI는 자동으로 켜지 않고, 설정 창을 열 때 다시 탐지해 "발견됨 · 켜기"로 안내한다. 사용자가 끈 provider를 다시 켜지 않는다.
- 스캔으로 켜진 provider도 OS 알림은 기본 꺼짐(§8)이다.
- 활성화된 provider가 하나도 없으면 오버레이는 오류가 아니라 안내 상태("설정에서 서비스를 연결하세요" + 설정 열기)를 보여준다. 현재의 전역 CLI 오류 화면은 이 안내 상태와 provider별 상태로 대체된다.

### 4.5 Luna Reserve 격리

`gpt-reserve` 판별과 "일반 창 0% + Reserve>0% → 활성 추론"을 `provider/codex.rs`로 완전히 옮긴다. 코어 `usage.rs`에는 일반화된 `UsageWindowRole::{Regular, FallbackReserve}`와 `ProviderUsageState.fallback_active`만 둔다. `pace.rs`는 `role == FallbackReserve`만 보고 이력·예측·알림에서 제외한다.

## 5. 정규화 타입

YAGNI 기준으로 합의한 최소 집합(2라운드 D4). Rust serde camelCase ↔ TS.

```rust
enum ProviderId { Codex, ClaudeCode, Antigravity }
enum ConnectionState {
    Disabled, ConsentRequired, Starting, WaitingForSession, Ready, Stale, NoLimits,
    CliMissing, CliUnsupported, LoginRequired, UnsupportedAuth, UnsupportedPlan, Error,
}
enum UsageWindowRole { Regular, FallbackReserve }
enum ScopeKind { Account, ModelGroup, Model }
enum Freshness { Confirmed, SessionReported, Stale }
enum ExtraUsageStatus { Active, LimitReached, SpendManaged }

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
    extra_usage: Option<ExtraUsageStatus>, // Claude 전용 배지(§3.3). None이면 표시 안 함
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
- **Claude**: `five_hour`→scope Account·300분, `seven_day`→10080분, `used_percent = utilization`(또는 statusLine `used_percentage`). `limits[]`에 `scope.model`이 있으면 Model scope 주간 창을 추가하고(`group: "weekly"`→10080분, 일반 창과 같은 Pace 적용), 없으면 만들지 않는다. `extra_usage`/`spend`는 baseline에서 빼고 `extra_usage` 배지로만 매핑(§3.3).
- **Antigravity**: `groups[].buckets[]`→scope ModelGroup(`scope_label = group.name`), `id = antigravity/<bucket.id>`, `remaining_percent = remaining_fraction*100`, `window "5h"/"weekly"`→분, `reset_time`→epoch(sentinel→None).

## 6. UI/UX

- 헤더 제목 `Codex Pace` → **`QuotaPacer`**.
- **provider 독립 표시**: 한 provider의 오류·미설치는 그 provider의 표시 영역(Compact는 선택 provider 상태, Large는 해당 섹션의 52px 상태 행)에만 나타난다. 현재 오버레이 오류 화면의 실행 파일 선택·자동 탐지 복귀는 Large 섹션 상태 행과 설정 창으로 옮긴다. 선택한 provider가 비활성화되면 Compact는 고정 순서(Codex → Claude Code → Antigravity)의 첫 활성 provider로 대체하되 저장된 선택은 유지하고, 활성 provider가 없으면 안내 상태를 표시한다.
- **Small(152×56)·Middle(280×72)**: 사용자가 고른 provider 하나만 고정 표시, 자동 전환 없음. 전환은 `⋯`·우클릭·트레이·키보드. 다른 활성 provider에 **확정된 소진 위험**이 있으면 Middle 구석에 **클릭 불가 경고점 1개**(tooltip/aria-label로 provider 식별)만 표시 — 드래그 우선과 충돌하지 않도록 클릭 핸들러를 두지 않는다.
- **Large(360px 폭)**: 활성 provider ≥2일 때만 헤더 아래 필터 바(`전체 | Codex | Claude | AGY`, 32px)와 provider별 섹션 헤더(28px, provider명+최신성)를 노출. 1개면 기존 밀도 유지. 높이 = 외곽16 + 헤더48 + 필터(0|32) + 섹션(28×N) + 행 합, **최대 520px**(모니터 작업영역도 상한), 초과 시 내부 스크롤. 행 높이: 단기 80, 장기 176, 표시전용 56, 폴백 48/56, 소진 44, 오류/대기 배너 52.
- **Rust `overlay_dimensions`와 React 행 분류를 하나의 layout projection으로 공유**해 높이 드리프트를 막는다(현재 두 곳에 중복).
- **설정 창**: "서비스 연결" 섹션 — provider별 활성화 스위치, 상태 배지(탐지됨+버전/미설치/동의 필요/로그인 필요/세션 대기/플랜 미지원), 실행 파일 경로 선택·자동 탐지 복귀, 첫 실행 이후 새로 발견된 CLI의 "발견됨 · 켜기" 안내. Claude는 OAuth 옵트인 동의(스캔으로 켜진 경우 `ConsentRequired` 해제), 그리고 프로필별 statusLine 상태(§2.2.4의 판정, 마지막 수신 시각, 디코딩한 원래 명령)와 연결·다시 연결·해제 버튼. Antigravity는 CLI 로그인 안내. 저장 성공 후에만 워커 활성/재시작 적용.
- **트레이·컨텍스트 메뉴**: `표시 대상 ▸`(켜진 provider 목록만, 자동 항목 없음 — Small·Middle은 자동 전환하지 않음), `새로고침`은 켜진 provider 전체.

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
- 앱은 Codex 없이 다른 provider만으로도 동작한다(§4.4).
- statusLine 2차 경로를 v1에 포함하며, Orca 등 특정 도구에 국한되지 않는 범용 체이닝 구조로 설계한다(§2.2).
- Claude 추가 사용량(`extra_usage`/`spend`)은 금액 없이 상태 배지로만 표시한다(§3.3).
- Claude 모델별 주간 한도는 응답에 있을 때만 일반 창으로 표시하고 Pace를 적용한다(§5.1).

남은 미결정 사항은 없으며, 구현 중 확인할 항목은 §11에 둔다.

## 10. 구현 단계

- **Phase 0 (완료)**: Claude OAuth 응답·UA 필터·Team 반환 확인, Antigravity `/usage` 스키마·기간 필드·턴 미소비 확인. fixture 확보.
- **Phase 1 (완료, `f5226a4`) — Rust 코어 + Codex 동등성**: provider 모듈·`usage_service`·공통 타입·`revision`, window id 네임스페이스, Luna Reserve 격리, settings/pace-history 마이그레이션. 기존 Codex 테스트 전부 통과 + v1→v2 이력/레거시 경로 승격 테스트.
- **Phase 2 (완료) — Antigravity + 다중 provider UI**: 2a(`a321ded`)에서 `antigravity.rs`와 다중 provider IPC를 기존 IPC와 병행 추가하고, 2b에서 UI를 새 IPC로 전환하며 Phase 1 호환 projection·호환 동작을 제거했다. 2b는 Rust layout projection(`UsageViewState.large_layout`)을 Large 행 분류·높이의 단일 원천으로 두고, 설정 v3(provider별 알림, `displayProvider`, `largeProviderFilter`), provider 사유 코드(`UsageIssueCode`) 현지화를 포함한다. 어댑터가 있는 provider만 `ProviderId::REGISTERED`로 노출하므로 Phase 3은 Claude를 여기에 추가해 UI를 확장한다.
- **Phase 3 (완료) — Claude**:
  - 3a(`5b93704`): `claude.rs` OAuth 폴러(401/403/429, 관대한 파싱, UA 상수, 리다이렉트 금지), 동의 단계(설정 v4 `oauthConsent`), Claude UI 노출, 추가 사용량 배지, 모델 범위 주간 창. 실제 토큰으로 1회 조회하는 수동 테스트 통과.
  - 3b(`650df25`, `1549fb1`): 브리지 사이드카(Cargo 워크스페이스 `bridge`·`bridge-protocol`, `scripts/prepare-bridge.mjs`, `bundle.externalBin`), 현재 사용자 전용 IPC, newest-wins 병합·statusLine 단독 모드, 체이닝 관리자, NSIS `NSIS_HOOK_PREUNINSTALL` 복원. CI는 clippy 전에 사이드카를 만들고 `--workspace`로 검사한다.
  - 착수 검증 실측(Windows 11): ⑴ 같은 브리지 명령 문자열을 Git Bash·PowerShell 5.1에서 실행하면 출력이 바이트까지 같고 종료 코드 42를 보존함. 공백이 든 경로는 두 셸 모두 실패해 8.3 짧은 경로를 쓴다. ⑵ 셸 고유 문법 명령이 각 부모 셸로 실행됨. ⑶ 브리지를 강제 종료하면 Job Object로 자식이 400ms 안에 끝남. ⑷ 브리지 경유 추가 지연은 중앙값 +40ms.
  - 실제 연결 QA(사용자 승인): Orca 스크립트를 감싼 뒤에도 Orca 전송이 유지되고, **Team 플랜 statusLine에도 `rate_limits`가 와서** 동의 없이 세션 보고값이 표시됨. 해제 후 파일 끝 줄바꿈이 사라지는 결함을 발견해 최소 텍스트 편집으로 바꿨다(§2.2.5). 사용자 실제 settings.json 사본으로 왕복이 바이트 동일함을 확인.
- **Phase 4 — 통합 검증**: typecheck·lint·test·rustfmt·clippy, Win/mac/Linux 수동 QA(동시 연결·드래그·투명도·트레이·OS 알림·다중 모니터), 문서 갱신.

## 11. 위험과 미확인

- **비공식·변동 스키마**: Claude OAuth·Antigravity 응답은 비공식/변동 가능. 관대한 파싱(모르는 필드 무시, 일부 창 실패 시 나머지 유지)+fixture 회귀로 방어. UA 필터 부재는 현재 동작이므로 429 백오프와 긴 주기 유지.
- **외부 statusLine 충돌**: 특정 도구를 가정하지 않는 판정·쓰기·핑퐁 방지 규칙(§2.2.4~2.2.5)으로 대응한다. 남는 위험: ⑴ statusLine을 능동적으로 재점유하는 도구와는 공존할 수 없으며(자동 재연결을 하지 않으므로 사용자 안내로 종결), ⑵ 브리지 실행 파일이 사라지면 사용자 statusLine 전체가 깨지고(앱 시작 시 점검·복구, 언인스톨 훅 해제), ⑶ 프로젝트·managed 스코프가 덮어쓰면 그 범위에서 live 값이 없다(OAuth가 계속 제공).
- **`agy` 단발 실행 부하**: 매 호출마다 language_server 기동 → 폴링 90~180초, 단일 inflight, 타임아웃.
- **계정 전환**: 계정 ID를 읽지 않으므로 같은 CLI 내부 계정 전환을 항상 자동 감지할 수 없음. 경로/프로파일 변경·사용자 "이력 초기화"에서 세대를 끊음.
- **미확인**:
  - Antigravity disabled·0% 버킷의 실제 형태와 미로그인 exit code
  - macOS·Linux 실환경 동작: Keychain JSON 읽기, Unix socket 권한, 프로세스 그룹 취소 전파, `dmg`·`appimage` 사이드카 번들
  - Windows 설치 프로그램의 제거 시 statusLine 복원 실동작
  - CI가 `main` 푸시와 PR에서만 돌아서, `develop` 커밋만으로는 macOS·Linux 빌드가 검증되지 않음
