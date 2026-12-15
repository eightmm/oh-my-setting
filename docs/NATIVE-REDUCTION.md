# 기본 실행과 설치 경로 정리

기준은 `a050de9cf` (#958, #959, #960 반영)다. #958에서 강제 역할 배정과 직접 편집 제한을 제거한 뒤에도 대화형 진입점이 tmux와 Room을 준비했다. N01은 기본 실행 경로를 분리하고 N02는 자식 프로세스에 넘길 환경변수 분류를 통합한다. N04는 실제 소비자가 확인되지 않은 설정과 중복 설치 코드를 제거한다.

## 동작과 전환

Git 작업 트리에서 대화형 `oms`, `oms panel`, `oms panel --repo PATH`는 선택한 CLI 한 개를 실행한다. 선택기 또는 `OMS_PANEL_MAIN`으로 지정한다. Codex, Claude, Antigravity는 자체 기본 권한과 세션 관리 기능을 쓴다. Pi는 기존 Codex gateway 구성을 사용한다. 기본 실행은 Plan, Room, Board, 역할 프롬프트, 추가 provider pane을 생성하지 않는다.

[실행 경로](../crates/oms-command-panel/src/native_panel.rs)의 `default_main`과 명시적 Board 실행은 프로세스 준비, 물리 호출 등록, 실행 직전 권한 확인, 사용량 증거 처리를 공유한다. 기본 실행도 작업 트리와 세션 잠금을 검증한다. 기존 소유자가 있거나 소유권이 불명확하면 새 실행을 거절한다. Board와 Room을 사용하거나 기존 소유 세션을 확인할 때는 `oms panel --layout split`을 사용한다. 기존 `--reopen`, 명시적 계정 지정, 이력, lease와 복구 형식은 유지한다.

## 삭제와 통합 근거

| 판단 | 호출자와 실행 경로 | 변경 근거와 대체 경로 | 호환성 및 확인 |
| --- | --- | --- | --- |
| REPLACE | `scripts/oms` → CLI registry → [panel run_mode](../crates/oms-command-panel/src/commands.rs) | 일반 실행에서 자동 Board 준비를 빼고 위의 단일 CLI 경로로 연결 | 명시적 레이아웃 유지. 가짜 CLI로 인자, 단일 호출, Room·Plan 미생성, 실행 증거 확인 |
| REMOVE | `oms-command-hooks/src/assignment.rs`는 이전 Rust 재수출만 남았고 저장소 내 참조 없음 | [task의 assignment](../crates/oms-command-task/src/assignment.rs)를 직접 사용 | 공개 CLI와 직렬화 기록 유지. 외부 Rust 경로 사용 여부는 미확인 |
| REMOVE | `oms-command-hooks/src/surfaces.rs`는 host_adapter 테스트 두 개만 참조 | 별도 설치 시뮬레이션과 해당 테스트를 삭제하고 [실제 설치기](../crates/oms-command-lifecycle/src/integrations.rs)로 소유권 검증 이동. 내부 판정 함수의 재수출도 제거 | [native_configuration_and_services](../crates/oms-command-lifecycle/tests/native_lifecycle.rs)에서 사용자 명령과 유사 경로, 메타데이터, 순서, 재설치와 제거 확인 |
| DEPRECATE | 과거 직접 편집 차단 hook의 설치 흔적 | 기존 설치기가 OMS 소유로 판정한 이전 기본값만 업데이트·제거 시 정리 | 사용자가 수정한 명령·matcher·timeout 보존. [스킬 회수 테스트](../crates/oms-command-lifecycle/src/transaction.rs)는 소유권과 롤백 검증 |
| REMOVE | [스킬 manifest](../skills.manifest.json)의 `reason` 8개는 파일 지문 외 의미상 소비자 없음 | 설치 조건과 힌트에 쓰는 필드는 유지하고 설명은 각 SKILL.md에 둠 | 정상 업데이트에서 소스 지문 변경. 기존 사용자 스킬 보존 규칙 유지 |
| REMOVE | 별도 `agent-role` 명령과 [역할 계약](../config/role-contracts.json)의 `writes`, `returns` | 하위 명령의 목록·정렬·설정 생성과 표 출력을 제거. [peer](../crates/oms-command-peer/src/peer.rs)에서 두 호출자의 프로필 검색을 공유하고 위임 시 `read_only` 판정 유지 | 기존 역할 파일은 수정하지 않음. `peer_contract`에서 프로젝트·사용자 우선순위와 검토 경계 확인. [모델 검사](../crates/oms-command-operations/src/native_model.rs)는 그대로 이전 |
| REMOVE | `panel --recommend`, `--recommend-profile`과 전용 규칙표 | 독립 CLI에서만 읽던 고정 티어 조언 삭제. 배정은 계속 명시적 모델·계정·effort와 패널 정책 사용 | 과거 배정 기록 유지. [panel_parity](../crates/oms-command-panel/tests/panel_parity.rs)에서 기존 배정 검증 |
| REMOVE | `panel --lead alternate`의 두 번째 Codex 창 생성·포커스·전송 | 계정 선택은 명시적 세션의 `--account` 사용. 추가 창은 native tmux 사용 | 기존 창과 바인딩을 삭제하지 않음. [orchestrator](../crates/oms-command-panel/src/orchestrator.rs)에서 기존 창과 계정 충돌 검사 유지. 제거된 CLI가 필요한 경우 이전 설치 버전에서 사용 |
| REMOVE | panel-core의 `activity`, `since`, 직접 신호 전송과 파일 내보내기 보조 함수, 패널의 미사용 분할·watch 진입점 | 워크스페이스에서 호출자가 없거나 테스트만 사용. [Board](../crates/oms-panel-core/src/board.rs), [활동 조회](../crates/oms-command-panel/src/provider_activity.rs), [터미널 중지](../crates/oms-panel-core/src/terminals.rs), [결과 내보내기](../crates/oms-panel-core/src/export.rs)는 기존 실행 경로 유지 | CLI, 작업 제어, 기존 기록 유지. panel과 panel-core 테스트로 검증. 외부 Rust 소비자는 미확인 |
| CONSOLIDATE | panel 계정 검증과 [routing](../crates/oms-panel-core/src/routing.rs)의 Codex 모델 캐시 해석 | 중복 파서를 제거하고 `Accounts::codex_serves_model`의 크기 제한 검증 공유 | 요청한 모델과 실제 제공된 모델, 모르는 quota를 구분. 계정 바인딩 테스트 적용 |
| CONSOLIDATE | panel, peer 실행·재개, 로그인, 모델 탐색, broker, harness, 신뢰 확인, 사용량·상태 표시의 중복 목록 | [provider_env](../crates/oms-scrub/src/provider_env.rs)에 알려진 변수 이름 15개와 분류를 모음 | 아래 경계에 따라 제거·거절·유지 동작을 구분. 실제 값은 분류기에 저장하지 않음 |

**KEEP** 선택적 Plan·Team·workflow와 `panel-routing.json`에는 명시적인 실행 경로가 있다.

**SIMPLIFY** 기본 실행과 Board는 별도 소유권 저장소 없이 기존 호출 기록을 공유한다. 환경변수 이름과 모델 캐시 검증은 한 곳에서 변경할 수 있다. 추가 crate, 의존성, 데몬과 스키마 변경은 없다.

**UNVERIFIED** [프로필](../config/capability-profiles.json)의 `container`, `remote`는 도구 및 설정 확인용이다. 범용 native 실행 백엔드는 지원하지 않는다. 외부 Rust·JSON 소비자 및 목록 밖의 공급자별 환경변수는 이번 저장소 감사 범위를 벗어난다.

## #963 이후의 실행 경로 감사

설치용 실행기는 인자가 없으면 검증된 dispatch에 넘길 명령이 없어 종료 코드 2로 실패했다.
이제 저장소의 실행기와 같이 대화형 터미널에서는 `panel`, 그 밖에는 도움말로 연결한다.
Claude 마켓플레이스에서 삭제된 `oms-panel-orchestrator` 항목을 제거했다.
작업 제어는 기존 감독 프로세스와의 호환을 위해 저장소 잠금 뒤에 작업별 잠금을 취한다.

`a14a51f1a`에서 workspace 참조, CLI 등록, 설치·업데이트, 테스트와 저장 형식을 확인했다. [명령 이관표](COMPONENTS.md#command-migration)의 그룹 명령은 기존 레지스트리를 진단에도 사용한다. 예전 이름을 실행하면 종료 코드 2와 새 표기를 반환한다. `agent-role`과 `deps`는 대체 명령이 없어 등록하지 않는다. 기존 서비스 ID와 실행 기록은 유지한다.

| 판단 | 호출자와 근거 | 유지 경로와 검증 |
| --- | --- | --- |
| REMOVE | #899·#901의 `GoalProjection`은 [campaign_usage](../crates/oms-command-autonomy/src/campaign_usage.rs) 내부 테스트만 호출했다. CLI·런타임에 연결되지 않은 목표별 결합 코드와 전용 테스트를 삭제했다. | 실제 캠페인은 `campaign.rs` → `summary` → `budget::project`에서 물리 호출·사용량·예약을 계속 집계한다. [예산 회귀 테스트](../crates/oms-command-autonomy/tests/campaign_usage.rs)를 유지한다. |
| CONSOLIDATE | [관리 작업](../crates/oms-panel-core/src/jobs.rs)의 별도 다중 작업 실행기는 parity 테스트에서만 직접 실행했다. 미사용 로그·정지 증명 래퍼와 정적 단축키 문자열도 제거했다. | 기존 감독 프로세스가 레시피 해시, 경로, UID, 세대와 소유권을 검사한다. [재시작 테스트](../crates/oms-panel-core/tests/parity.rs)는 실제 승인 파이프를 거친다. 제어 요청과 로그·보관은 같은 레코드 잠금을 쓴다. |
| REMOVE | tick의 독립 텍스트 출력기·파서와 일정 확인 사본은 실제 명령에서 호출되지 않았다. 상태 모듈의 캐시 경고도 호출자가 없었다. | [tick](../crates/oms-command-lifecycle/src/tick.rs)은 기존 JSON 영수증과 실행당 한 번만 재개하는 콜백을 사용한다. 일정·일일 제한·손상된 영수증의 거절 테스트는 유지한다. |
| SIMPLIFY | Plan의 사용되지 않는 투영 래퍼와 Team 요청 래퍼 두 개를 삭제했다. | runtime이 직접 쓰는 `oms-work-inspect`와 `services_team_requests`의 기한·한도가 있는 승인 경로를 유지한다. Plan의 직접 의존성 하나만 제거했다. |
| REMOVE | [bootstrap](../crates/oms-bootstrap/src/route.rs)의 별도 exec API는 부모 실행기와 설치 스크립트에서 사용하지 않았다. | `native_args`와 검증된 비공개 dispatch를 유지한다. [설치 테스트](../tests/install-lifecycle-smoke.sh)는 새 명령, 이전 명령 거절, 이전 OMS 스킬 정리와 같은 이름의 사용자 파일 보존을 확인한다. |
| KEEP | 기본 실행은 `commands::run_mode` → `native_panel::default_main`을 쓴다. `watch`에서 여전히 `orchestrator::Panel`을 읽는다. Graph·Memory·Plan·Autopilot·Recipe에 명시적 CLI 경로가 있다. | 선택적 Board와 기존 세션의 소유권·복구를 유지한다. 앱과 플러그인은 현재 `oms state dashboard` 및 MCP를 사용한다. |

**UNVERIFIED** 외부 Rust 소스가 삭제한 내부 API를 직접 가져오는지는 확인할 수 없다. 외부 프로젝트는 변경하지 않는다. 회귀가 발견되면 해당 변경을 되돌린 빌드를 같은 설치 절차로 배포한다. 원래 실행 기록이나 lease를 초기화할 필요가 없다.

## 자격 증명 경계

- 네이티브 자식에게 다른 공급자의 알려진 override를 넘기지 않는다. 별도 계정에 바인딩한 Codex·Claude 실행은 해당 계정과 충돌하는 override도 제거한다. Claude의 기존 자격 증명 충돌 거절은 유지한다.
- Codex·Claude 로그인과 상태 확인은 외부 키를 제거한다. 구독 확인은 설정한 Codex endpoint를 보존한다. gateway는 기존 override를 정리한 뒤 자체 로컬 설정을 적용한다.
- 유료 API 전환 스위치와 구독 인증의 의미를 분리한다. 계정 지정, 모델, effort와 사용량 증거는 각각 독립적이다. 새 공급자용 환경변수를 지원할 때 분류와 자식 프로세스 테스트를 함께 갱신한다.

## 패널과 설치 경로 후속 정리

- 패널 v52에서 시작 양식의 Lead 선택과 목표 앞에 붙던 문구를 삭제했다. 이 문구로 동료를 실행하는 소비자는 없었다. 명시적인 Room 대화와 실행 영수증은 유지한다. 이전 패널 URI도 계속 읽는다.
- Codex 플러그인 설치 확인은 `oh-my-setting-local`만 조회한다. 이전 CLI가 `--marketplace` 인자를 인식하지 못할 때만 전체 목록으로 재시도한다. 시간 초과나 다른 오류로 사용자 마켓을 제거하거나 조회 범위를 넓히지 않는다.

## 이전 릴리스의 검증 기록과 복구

`617c183c4` 이후의 역할·패널 정리는 아래 집계에서 제외했다. N01·N02·N04의 변경 hunk 기준으로 Rust 운영 코드 409줄 추가, 700줄 삭제, 테스트 159줄 추가, 125줄 삭제다. 물리 행 수이며 통합 테스트와 인라인 테스트를 구분했다. 같은 파일의 RPC 코덱과 협업 라우팅 후속 변경은 제외했다.

로컬 회귀 검사에서 panel 라이브러리 422개, provider_env 1개, 계정 로그인 4개, 외부 키 및 계정 격리 peer 3개, 설치·회수 2개, 스킬 3개, 모델 탐색 1개, 역할 17개가 통과했다. 역할 테스트의 보조 실행용 1개는 ignored다. 가짜 CLI와 격리된 설치 경로를 사용했다. 이 범위의 실제 공급자 벤치마크와 호스팅 CI는 NOT_RUN이다.

회귀가 확인되면 해당 변경을 되돌린 검증된 버전으로 설치 관리자를 다시 실행한다. 기존 저장 상태를 이관하거나 삭제할 필요가 없다. 이전 Board 사용 방식만 필요하면 명시적 레이아웃으로 접근할 수 있다.
