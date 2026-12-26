# QuotaPacer

[한국어](README.md) | [English](README_EN.md)

QuotaPacer는 AI 코딩 에이전트 **Codex, Claude Code, Antigravity**의 현재 계정 남은 사용량과 사용 페이스를 작은 데스크톱 오버레이로 보여주는 비공식 크로스 플랫폼 앱입니다.

> 이 프로젝트는 OpenAI, Anthropic, Google의 공식 제품이 아닙니다. 각 서비스가 사용량을 어떻게 얻는지는 [데이터와 개인정보](#데이터와-개인정보)에 정리되어 있습니다.

제품 원칙과 기술·UX 결정은 [프로젝트 방향성](docs/PROJECT_DIRECTION.md)과 [다중 provider 설계](docs/MULTI_PROVIDER_USAGE.md)에 정리되어 있습니다.

![Small, Middle, Large 오버레이 구성](docs/assets/overlay-modes.svg)

## 핵심 기능

- **세 가지 정보 밀도의 항상 위 오버레이**
  - 세 크기 모두 트레이·우클릭 메뉴나 Large 헤더 아이콘 칩에서 고른 표시 서비스(여러 개 가능)를 함께 보여줍니다. 서비스는 공식 단색 아이콘과 이름으로 구분합니다.
  - Small: 서비스 수와 관계없이 서비스마다 같은 링 셀을 둡니다. 왼쪽에 공식 아이콘과 기간(`5h`·`7d`), 오른쪽 원형 링 안에 잔량 %를 표시하고, 주간 창은 `I`자 계획 눈금을 함께 그립니다(1개 98×56, 3개 242×56).
  - Middle: 서비스마다 대표 창의 통합 페이스 게이지, 리셋·지연·소진 구분이 붙은 시간, 주간 `7d` 칩을 표시합니다. 주간 조기 소진 예측이 확정되면 칩에 예상 요일과 시각이 나타납니다. 숨긴 서비스에 확정된 소진 위험이 있으면 작은 경고점이 나타납니다.
  - Large(Pace Board): 실제 반환된 모든 제한 창을 서비스별 블록의 2행 레인으로 표시하고, `21시까지 9%p 여유`·`3%p 당겨씀` 같은 행동 문구를 보여줍니다. 레인 오른쪽 셰브론을 누르면 오버레이 크기와 위치는 그대로 둔 채, 그 레인 바로 아래(화면 아래쪽 경계에 걸리면 레인 바로 위)에 레인 열과 같은 폭의 불투명 팝오버가 겹쳐 떠서 근거 3타일, 주간 창의 요일별 배분, 예측 기준과 속도 비교, 리셋 타임라인(리셋 전 소진이 예상되면 `현재 → 소진 예상 → 리셋` 강조 상자), 기준 시각과 게이지 범례(ⓘ), 주간 창의 `주간 계획 설정 ↗`를 보여줍니다. 팝오버 높이는 유형별 고정값(5시간 174px·소진 위험 226px, 주간 270px·소진 위험 322px)이고, 다른 앱을 클릭하면 자동으로 닫히며 셰브론·`Esc`·오버레이 드래그·숨김·크기 변경으로도 닫힙니다. 오버레이는 팝오버가 열려 있어도 설정한 투명도를 유지합니다.
  - 설정 창: 오버레이 바로 옆에 열리는 520×660 프레임리스 창입니다.
- **서비스별 독립 연결**
  - Codex·Claude Code·Antigravity를 각각 켜고 끌 수 있습니다. 어떤 조합으로도 동작하며, Codex가 없어도 됩니다.
  - 첫 실행 때 설치된 CLI를 한 번 스캔해 발견한 서비스를 켭니다.
- **예측과 계획**
  - 24시간 미만 창은 관측 신뢰도와 소진 위험을 보여줍니다.
  - 24시간 이상 창은 사용 계획과 예상 소진을 비교합니다.
- **알림**: 확정된 위험은 오버레이에 바로 표시하고, 서비스별로 OS 알림을 켤 수 있습니다. 같은 서비스에서 동시에 확정된 경고는 한 건으로 묶어 보냅니다.
- **갱신**: 주기적 갱신과 변경 이벤트를 반영합니다. 연결이 끊기면 마지막 값을 유지하고 자동으로 다시 연결합니다.
- **Claude Code 추가 기능**
  - 추가 사용량(크레딧)은 금액 없이 상태 배지로만 표시합니다.
  - 선택적으로 statusLine을 연결하면 세션 중 값을 실시간으로 받습니다.
- **조작과 설정**
  - 드래그로 이동하고, 투명도·언어·페이스 설정과 창 위치를 저장합니다.
  - 선택적으로 시스템 로그인 시 자동 실행합니다.
  - 트레이와 더보기·우클릭 메뉴에서 크기, 표시할 서비스, 설정, 새로고침, 숨기기, 종료를 고를 수 있습니다.

## 사용 요구 사항

사용할 서비스의 CLI를 설치하고 로그인해 두면 됩니다. 쓰지 않는 서비스의 CLI는 필요 없습니다.

| 서비스      | 요구 사항                                                                                                                                                                                                                             |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Codex       | Codex CLI 0.144.6 이상 권장. 계정 사용량 조회를 지원하는 인증(ChatGPT 로그인 권장)으로 로그인. API Key와 Amazon Bedrock 인증은 지원하지 않습니다. 안내 버전보다 낮아도 app-server 초기화와 필수 메서드가 동작하면 사용할 수 있습니다. |
| Claude Code | `claude` CLI로 Claude 구독 계정에 로그인. 상시 조회는 설정의 **상시 조회 허용**을 켜고 저장합니다. API 키 인증은 구독 사용량이 없어 지원하지 않습니다.                                                                                          |
| Antigravity | `agy` CLI **1.1.11 이상**으로 계정 로그인. 그보다 낮은 버전은 사용량 조회가 대화로 처리되어 quota를 쓰므로 조회하지 않습니다. `GEMINI_API_KEY` 연결은 계정 사용량이 없어 지원하지 않습니다.                                           |

CLI는 설정 경로, 서비스별 환경변수(`CODEX_CLI_PATH`·`CLAUDE_CLI_PATH`·`AGY_CLI_PATH`), `PATH`, 운영체제 보조 탐지, 기본 설치 경로 순으로 찾습니다. 찾지 못하면 설정 창에서 실행 파일을 직접 고를 수 있습니다.

## 소스 빌드

- Node.js 22.13 이상과 npm
- Rust stable(저장소의 `rust-toolchain.toml` 기준)
- 플랫폼별 [Tauri 사전 준비 항목](https://v2.tauri.app/start/prerequisites/)

```sh
npm install
npm run tauri dev
```

배포용 빌드는 `npm run tauri build`로 생성합니다. 두 명령 모두 Claude statusLine 브리지 사이드카(`quotapacer-bridge`)를 먼저 빌드합니다. Linux에는 WebKitGTK와 AppIndicator 개발 패키지가 추가로 필요합니다.

## 검사

```sh
npm run typecheck
npm run lint
npm test
npm run prepare:bridge
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path src-tauri/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --workspace --lib
```

`src-tauri`는 앱, 브리지(`bridge`), 공유 프로토콜(`bridge-protocol`)로 구성된 Cargo 워크스페이스입니다.

## 데이터와 개인정보

**서비스별로 사용량을 얻는 방식**

- **Codex:** 인증 토큰과 계정 이메일을 읽지 않습니다. 사용자가 로그인한 Codex CLI의 app-server 인터페이스만 사용합니다.
- **Antigravity:** 토큰을 읽지 않습니다. `agy -p "/usage" --output-format json`이 돌려주는 사용량만 사용합니다. 이 조회는 대화를 시작하거나 quota를 쓰지 않습니다. QuotaPacer는 조회 중 자동 업데이트 확인을 끄며, `agy`를 직접 실행하면 평소처럼 업데이트를 확인합니다.
- **Claude Code:** 사용자가 **상시 조회 허용**을 켜고 저장한 경우에만 API를 조회합니다. 로컬 Claude 로그인 토큰(`~/.claude/.credentials.json`, macOS는 Keychain)을 **조회할 때마다 읽어 Anthropic 사용량 API에만** 보냅니다.
  - 토큰을 저장하거나 로그에 남기지 않습니다.
  - 토큰 갱신은 Claude CLI에 맡기고, 앱이 직접 갱신하지 않습니다.
  - 이 사용량 API는 Anthropic이 공개 문서로 제공하는 인터페이스가 아니라서 예고 없이 바뀔 수 있습니다.
  - 동의 전에는 토큰 파일에 접근하지 않습니다.

**Claude statusLine 연결 (선택)**

- 설정 창에서 직접 연결할 때만 `~/.claude/settings.json`을 수정합니다.
- 수정 전에 원본을 백업하고, statusLine 명령 문자열만 바꿉니다. 기존 statusLine 명령은 그대로 실행됩니다.
- 브리지는 사용량 수치와 리셋 시각만 현재 사용자 전용 로컬 통로로 앱에 전달합니다.
- 해제하거나 앱을 제거하면 원래 내용으로 되돌립니다.
- 사용량 조회 동의 없이 statusLine만 연결해도 세션 중 값은 받을 수 있습니다. 서비스를 꺼도 연결은 유지되며 설정에서 별도로 해제할 수 있습니다.

**저장하는 것**

- `pace-history.json`: 예측에 필요한 제한 창 식별자·리셋 시각·사용률·관측 시각과 알림 상태를 최대 25시간 보존합니다. 설정에서 삭제할 수 있습니다.
- 설정: 서비스별 켜기·CLI 경로·동의·알림 여부, 오버레이 표시·페이스 설정, statusLine 연결 상태와 백업.

## 플랫폼 참고 사항

- 모든 플랫폼에서 오버레이, 레인 팝오버, 설정 창을 네이티브 렌더러로 그립니다. 세 화면은 `tiny-skia`와 `cosmic-text`를 공유합니다. Windows는 Win32 레이어드 창과 UI Automation을, Linux는 GTK3 DrawingArea와 Cairo 및 ATK/AT-SPI를, macOS는 AppKit 레이어와 NSAccessibility를 사용합니다.
- 설정 창은 요청할 때 생성하고 닫을 때 파괴합니다. 열려 있는 창에 다시 접근하면 포커스를 돌려주고 요청받은 섹션으로 스크롤합니다. CLI 파일은 운영체제의 파일 선택 창에서 고릅니다. Linux 네이티브 경로는 XDG 데스크톱 포털로 데스크톱의 기본 창(GNOME, KDE 등)을 띄우고, 포털이 응답하지 않으면 GTK 창을 띄웁니다.
- 시작 전에 `QUOTAPACER_OVERLAY_RENDERER=webview`를 지정하면 오버레이, 레인 팝오버, 설정에 WebView 경로를 사용합니다.
- macOS 투명 창은 Tauri private API를 사용하므로 현재 구성은 Mac App Store 배포 대상이 아닙니다.
- macOS에서 Claude 사용량을 처음 조회할 때 Keychain 접근 허용 창이 뜰 수 있습니다.
- Linux의 항상 위, 포커스, 투명도와 창 위치는 X11·Wayland 및 데스크톱 환경에 따라 다를 수 있습니다.
- 자동 시작은 운영체제의 로그인 항목을 사용하며 설치 패키지에서 실제 재로그인 동작을 확인해야 합니다.
- Claude statusLine 브리지는 Windows의 Git Bash와 PowerShell에서 검증했습니다. macOS·Linux 동작과 Windows 설치 프로그램의 제거 시 복원은 플랫폼별 수동 검증이 필요합니다.
- OS 알림과 다중 모니터·DPI 동작은 플랫폼별 수동 검증이 필요합니다.

## 라이선스

QuotaPacer는 [MIT License](LICENSE)로 배포됩니다. Pretendard 글꼴에는 별도의 [SIL Open Font License](src-tauri/resources/licenses/Pretendard-OFL.txt)가 적용됩니다.

### 상표 고지

OpenAI, Claude, Antigravity 및 각 로고는 해당 소유자의 상표이며, QuotaPacer는 비공식 도구입니다.

OpenAI, Claude, Antigravity and their logos are trademarks of their respective owners; QuotaPacer is an unofficial tool.

오버레이와 설정 창의 서비스 카드는 데이터의 출처를 구분하기 위해서만 작은 단색 서비스 아이콘을 사용하며, 앱 아이콘·트레이 아이콘·창 제목에는 사용하지 않습니다.
