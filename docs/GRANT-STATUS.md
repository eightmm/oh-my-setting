# 협업이 멈춘 이유 확인

[기본 협업 안내](NATIVE-COLLABORATION.md#실행과-복구)의 체크아웃별 읽기 승인과
[기존 세션 수신함](../crates/oms-command-peer/src/auto_consult/background.rs)을 사용한다.
`oms consult --auto-status`의 `collaboration.reasons`에는 여러 사유가 동시에 나타날 수 있다.
터미널과 MCP App은 같은 요약을 사용한다. 진단은 외부 요청을 보내거나 권한을 변경하지 않는다.

| 사유 | 의미와 처리 |
|---|---|
| `grant_not_configured`, `grant_revoked`, `grant_expired` | 승인 기록 없음, 명시적 철회, 새 호출 기한 만료를 구분한다. 사용자가 직접 승인하기 전까지 로컬 작업을 계속할 수 있다. |
| `budget_exhausted`, `budget_reserved_for_returns` | 각각 전체 한도 소진, 중첩 요청의 복귀를 위해 남은 자리가 예약된 상태다. |
| `concurrency_limit_reached`, `result_pending` | 동시 실행 한도는 체크아웃에서 공유한다. 응답 대기 여부는 현재 수신함의 호출만 집계한다. 실행기 유실로 결과를 알 수 없는 건은 자리를 계속 차지한다. |
| `result_ready_unread` | 수신 확인 전인 성공 응답이 있다. `--result`로 읽는다. 알림을 닫아도 응답 확인으로 처리되지 않는다. |
| `outcome_unknown` | 소유자가 사라진 실행이다. 실행 증거를 확인하기 전에는 재시작하지 않는다. CLI 상태 조회만 잠금을 검사하므로 화면은 마지막 저장 상태를 표시할 수 있다. |
| `session_identity_mismatch` | 명시한 `--session`과 호스트 식별자가 충돌하거나 식별자가 유효하지 않다. 세션 이름으로 호스트의 수신 권한을 대체할 수 없다. |
| `no_eligible_peer` | 승인한 모든 경로가 로컬 검사에서 제외됐다. `targetReasons`는 `targets`와 같은 순서다. |
| `provider_unavailable`, `account_unavailable`, `model_or_effort_unsupported` | 실행 파일, 계정 격리 또는 모델 선택을 확인할 수 없다. 정확한 모델을 지정할 수 없는 ACP도 제외한다. |
| `same_provider`, `requester_unavailable`, `billing_not_authorized` | 동일 제공자, 요청자 식별 실패, API 비용 미승인을 구분한다. |
| `authentication_failure`, `quota_unavailable` | 최근 실패한 프로세스가 표준 오류로 인증 실패 또는 한도 소진을 명시했다. 현재 로그인이나 잔여량은 조회하지 않는다. |
| `recent_authentication_signal`, `capacity_cooldown` | 실패한 작업 출력에 인증 관련 표현이 있거나 용량 관련 신호로 대기 중이다. 모델이 인용한 문구도 포함될 수 있다. 이 신호만으로 계정 상태를 확정하지 않는다. |
| `session_soft_limit_reached` | 세션별 권고 한도에 도달했다. 이미 승인한 범위 안에서 직접 요청과 결과 수신은 가능하다. |
| `awareness_disabled`, `cooldown_active` | 선택적 제안이 꺼졌거나 최근 안내 후 대기 중이다. 직접 요청과 결과 수신은 가능하다. |
| `unsupported_host_event` | 현재 콜백은 관찰만 가능했다. 다음 지원 경계까지 제안을 보류한다. |
| `no_opportunity_observed`, `awareness_unknown` | 지정 세션에 기회가 기록되지 않았거나 상태를 읽을 수 없다. 모델이 호출하지 않은 동기는 추정하지 않는다. |

## 한도와 기한

`remaining`과 기존 `available`은 신규 요청의 남은 자리다. 승인된 목표별 예산은
체크아웃 한도 안에서만 쓸 수 있다. 새 목표, 세션 교체, 압축, 실패, 취소,
실행기 유실은 한도를 늘리지 않는다. `--set-defaults`로는 승인을 만들 수 없다.

운영자가 `--max-calls 1..64`로 정한 총한도에서 `charged`와 중첩 복귀용
`heldReturns`를 뺀 값이 `remaining`이다. `freeSlots`는 동시 실행 여유다.
`--session-soft-limit 0..64`는 사용자 기본값과 체크아웃 승인에서 설정하며 0이면
별도 제한이 없다. `advisoryCapacity`는 적용 가능한 권고 한도, 가용 예산, 동시 실행 여유 중
최솟값이다. 관찰 비활성화나 미확정 실행 등으로 0이 될 수 있다. 이 값은 실행 권한을 부여하지 않는다.
교체한 유료·실패·취소를 포함한 사용 기록은 기존 비공개 승인 디렉터리의 `history/`에 남는다.
이전 버전으로 돌아갈 때에는 미결 실행을 정리하고 기록을 보존한 뒤 구버전에서 읽을 수 있는
한도와 옵션으로 재설정한다. 새 필드가 있거나 2 MiB를 넘는 승인은 구버전에서 거부될 수 있다.

운영자가 `--allow-auto`에 선택적으로 지정하는 `--expires-at`은 시간대를 포함한
RFC 3339 시각이다. 초 단위로 저장하며, 만료 시 `enabled`가 참이어도 새 요청의
여유는 0이다. 예약할 때와 실행 직전에 확인한다. 이미 실행 중인 요청에는 기존
시간 제한이 적용되고 결과는 남는다. 실행기를 시작하지 못한 대기 건은 같은
세션에서 취소할 수 있다. `--disable-auto`는 승인을 철회하고 진행 중인 비동기
호출의 중단도 요청한다. 교체 전에 미결 요청과 결과를 확인한다. 자동 갱신은 없다.

## 세션과 호환성

`collaboration.inboxScope`로 응답 대기와 미확인 결과의 집계 범위를 확인한다.

- `session`은 호스트 ID 또는 명시한 세션의 호출만 표시한다.
- `checkout`은 세션 ID 없는 상태 조회와 두 패널의 공유 요약이다.
  체크아웃의 호출 이력을 보여 주며 결과 알림은 보내지 않는다.
- `unavailable`은 세션 식별자가 충돌하거나 유효하지 않은 경우다.
  호출 목록을 숨기고 `requests`, `sessionPending`, `unread`를 `null`로 표시한다.

최상위 `pending`과 예산은 모든 세션이 공유한다. `--session`을 명시하면
`requests`도 해당 세션으로 한정한다. 기존 실행 복구가 이전 예약을 확인할 수
있도록 세션을 명시하지 않은 조회에서는 체크아웃의 전체 요청 ID 목록을 유지한다.
상태 조회는 질문과 답변 본문을 반환하지 않는다.

- 호스트에 세션 ID가 없다면 읽기 자문은 `--session`을 명시할 수 있다.
  새 비동기 쓰기는 제출과 수신에 같은 `OMS_SESSION_ID`가 필요하다.
  이전에 만든 식별자 없는 쓰기 영수증은 그대로 읽을 수 있다.
- MCP Tasks는 호스트에 귀속된 비동기 요청의 실행 기록을 재사용한다.
  생성 시각이 없는 이전 요청은 기존 CLI 또는 MCP 결과 조회를 사용한다.
  취소 요청과 중단 확인은 별도 상태다. 완료된 요청의 MCP 취소는 응답을
  읽거나 알림을 닫지 않는다. 결과 수신이 패치나 게시를 승인하지 않는다.
- [기존 승인 규칙](../crates/oms-command-peer/src/auto_consult.rs)과 잠금, 지출 및
  복귀 기록을 유지한다. 새 기한 필드가 없는 기존 승인에는 시간 제한을 추가하지
  않는다. 구형 실행기는 새 필드를 거부할 수 있어 롤백 시 실행 중인 요청을
  정리하고 새 기한이 있는 승인을 철회한 뒤 호환되는 실행기로 상태를 확인한다.
  승인 파일을 수동으로 지우지 않는다.
- [경로 검사](../crates/oms-command-peer/src/providers.rs)는 단일 후보에도 적용한다.
  인증과 사용량 신호는 우선순위에 반영한다. 요청한 모델과 실제 제공 모델의
  일치, 독립성, 실시간 푸시는 이 요약만으로 입증할 수 없다.

[모의 제공자 테스트](../crates/oms/tests/native_entry_contract.rs)는 MCP 호스트 종료 후
CLI 재조회, 세션 교체, 중복 방지, 취소와 시간 초과, 계정·모델·승인 진단을 검사한다.
[관찰기 테스트](../crates/oms-command-hooks/src/observer.rs)는 재개, 압축 및 지원 경계에서
중복 안내를 억제하는지 확인한다. 실제 계정 성능은 [별도 비교 실험](NATIVE-BENCHMARK.md) 대상이다.
