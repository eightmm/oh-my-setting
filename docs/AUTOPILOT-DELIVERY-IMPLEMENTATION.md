# Autopilot delivery recovery implementation

상태: **설계 Draft — 실행 코드나 설치 동작을 추가하지 않는다.**
2026-12-01의 main `03b61f15211ce9d2ca223cc74678eef751807824`를 기준으로
[#752](https://github.com/eightmm/oh-my-setting/issues/752)와
[#767](https://github.com/eightmm/oh-my-setting/issues/767)의 남은 범위를 나눈다.
Draft PR 작성 권한과 실제 PR merge·설치·예약 실행의 권한은 별개다.

## 1. 이미 구현된 경계

| 근거 | 재사용할 동작 | 남은 일 |
|---|---|---|
| [#764](https://github.com/eightmm/oh-my-setting/pull/764), [delivery.rs](../crates/oms-command-landing/src/delivery.rs) | 명시적 `land --merge`에서 draft를 ready로 전환; 전후 identity와 CI 확인 | autopilot의 frozen merge intent와 연결 |
| [#772](https://github.com/eightmm/oh-my-setting/pull/772), `validate_expected_head` | local·remote·PR head가 같은 full SHA일 때 기존 PR만 merge; branch update/push/create/delete 없음 | 인계 후 재시작과 merge 결과 판별 |
| [#773](https://github.com/eightmm/oh-my-setting/pull/773), `recorded_merge` | 같은 request의 private `passed` + `MERGED` receipt를 idle lock 아래 확인해 저장된 성공 반환 | merge 후 receipt 저장 전 crash는 이 빠른 경로의 증거가 부족함 |
| [reconcile.rs](../crates/oms-command-landing/src/reconcile.rs) | saved receipt, 정확한 PR head, target reachability, 동일 tree, full CI를 읽기 전용으로 확인 | 중간 receipt마다 허용 형태가 다름; autonomy가 `verified`를 소비하는 계약 필요 |
| [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs) | acceptance/review 뒤 draft prepare/publish, 이후 `done`; `live()`는 frozen base 일치를 먼저 요구 | opt-in delivery 추적, base 이동 뒤 결과 관측·복구 |
| [delivery.rs](../crates/oms-command-landing/src/delivery.rs), `land_pr` | merge 후 proof 부족 시 `merge-commit-pending-ci` 또는 `full-ci-required` 기록 | 보류 설치를 다음 유지보수에서 정확한 SHA로 재시도 |

#752 최초 본문의 “draft를 ready로 만들지 못함”은 이미 해결됐다.
`--draft-pr`와 gate 통과만으로 merge를 허용한다는 초기 제안은 채택하지 않는다.
Draft 생성과 merge 권한을 구분하는 현재 계약을 유지한다.

## 2. 기존 중단 지점 보존

`oms/fix/autopilot-draft-land`는 세 번째 독립 gate 실패 뒤 local/unpublished로
중단되었다. [마지막 리뷰 기록](https://github.com/eightmm/oh-my-setting/issues/752#issuecomment-7308384870)은
fresh design을 요구한다. 이 문서는 그 branch를 재시도하거나 네 번째 gate를 여는 변경이 아니다.
새 구현은 기존 patch를 확보해 비교하되, 미해결 지점을 현재 main에서 각각 확인한다.
확인하지 못한 로컬 branch를 복원했다고 주장하지 않는다.

`oms/fix/retry-deferred-install`의 최신 상태는
[#767 round 4 기록](https://github.com/eightmm/oh-my-setting/issues/767#issuecomment-7317479101)의
`b53f7e4e2`에서 parked다. 세 번 실패 시 중단하는 기준을 이미 넘었으며,
이 문서 갱신은 branch 재개나 다음 gate 실행 권한을 부여하지 않는다.
기록에 따르면 그 미병합 branch에서는 다음 세 항목이 수정됐다.

- `pending-install.record`가 `.json` receipt scan 밖에 있고 `land notes` 회귀가 추가됐다.
- `retry_pending_install`의 error 경로는 interrupted flag가 설정되면 130을 보존한다.
- merge 뒤 pending 기록은 best effort이며 실패하면 retry 유실을 stderr로 알린다.

남은 blocker는 성공·없음으로 처리하는 경로의 cancellation, subdirectory `--repo`의
canonical Git root 결속, 병렬 fixture의 executable 작성 중 `ETXTBSY`다.
이는 issue의 review 기록이며 이 문서가 해당 로컬 branch를 직접 실행한 결과는 아니다.
`RetryFixture`와 deferred retry 구현은 main에 아직 없으므로 이미 출시된 동작으로
취급하지 않는다. 아래 DL-01–04는 현재 구현과 그 기록을 대조할 작업 단위다.

## 3. DL-01: 정확한 publication의 읽기 전용 판별

소유 crate는 `oms-command-landing`이다. 기존 `land reconcile` 관측 코어를
typed service로 노출하거나 기존 호출을 재사용한다. autonomy가 receipt 디렉터리,
GitHub 응답, install state를 직접 해석하는 두 번째 구현을 만들지 않는다.

입력은 저장된 `(repository, remote, target, head_branch, expected_head, PR number,
publication intent digest, land request)`다. publication 이후 identity는 바뀌지 않는다.
외부 응답의 branch 이름이나 URL을 명령 또는 새 권한으로 취급하지 않는다.

| 제안하는 typed 결과 | 의미 | 다음 동작 |
|---|---|---|
| `open-at-reviewed-head` | 기존 PR과 local/remote head가 frozen identity에 일치 | DL-02의 명시적 intent로 한 번의 pinned land dispatch |
| `merged-verified` | receipt, 원격 PR, reviewed head/tree, target 포함 관계, 필요한 CI가 검증됨 | 같은 delivery 완료 기록; 재merge 없음 |
| `pending` | CI 진행 중 또는 아직 불충분한 관측 | 기존 bounded wait/resume; 새 publication 없음 |
| `unknown` | network 오류, 필요한 object/receipt 부재, 호출 결과 미확인 | 이름 있는 park; 성공이나 재시도로 추정하지 않음 |
| `identity-changed` | PR head/branch/target/destination 또는 frozen intent 불일치 | refuse; 새 검토·권한 없이 head 변경 없음 |

현재 `land reconcile`의 JSON verdict는 `verified`, `superseded`, `refused`,
`unverified`다. 위 이름은 새 typed 계약 제안이며 현재 API라고 주장하지 않는다.
`recorded_merge`는 **같은 완료 request의 saved success replay**다.
receipt가 없거나 `running`만 남은 모든 crash를 해결하는 일반 원격 복구가 아니다.
기존 observer가 허용하지 않는 중간 receipt는 최소 증거를 명세한 후 확장하거나
`unknown`으로 남긴다. “PR가 merged이므로 성공”이라는 receipt 없는 경로는 추가하지 않는다.

검증은 [landing_contract.rs](../crates/oms-command-landing/tests/landing_contract.rs)의
reconcile/expected-head fixture를 확장한다. merge 직후 종료, saved success replay,
unrelated target advance, force rewrite, 다른 PR number, head 교체, CI 대기/실패,
remote 오류를 구분한다. 관측 경로의 write/merge 호출 수는 0이어야 한다.

## 4. DL-02: autopilot delivery intent와 복구

소유자는 [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs)와
[services.rs](../crates/oms-command-autonomy/src/services.rs)의 기존 outer receipt다.
새 scheduler나 별도 task ledger를 만들지 않는다.

### 권한과 호환성

새 `autopilot --land` opt-in을 도입한다면 frozen contract에 `land`를 저장하고,
`draft_pr=true`, `review_mode=gate`, published head에 바인딩된 PASS를 모두 요구한다.
옵션이 없거나 legacy receipt에 필드가 없으면 publish-only를 유지한다.
stage 이름, 모델 문장, replay, tick 호출은 merge 권한을 만들지 않는다.
새 필드의 validation, canonical contract digest, options-match, continuation builder를
같은 변경에서 갱신하고 지원하지 않는 조합은 실행 전에 거부한다.

publication 성공 후 owner·proposal digest·acceptance verifier·review evidence·
spec digest·branch·base·head·tree·PR identity·intent digest를 immutable binding으로 저장한다.
mutable observation/attempt와 immutable binding을 논리적으로 분리하고,
CAS는 기존 receipt digest와 owner를 확인한다. 실제 wire 이름과 schema는 구현 PR에서
고정하며 legacy fixture를 함께 갱신한다.

### 실행 및 재진입

1. `run`, `reenter`, `decide`, tick resume 모두 기존 owner, claim, proposal-digest,
   approval, options-match 검사를 거친다. landing stage 조기 반환으로 우회하지 않는다.
2. binding이 없으면 기존 prepare/publish 경로만 실행한다. binding이 있으면 이를
   반복하지 않고 DL-01 관측부터 시작한다.
3. exact head의 열린 PR 확인 후 durable dispatch intent를 먼저 저장한다.
   호출은 기존 `land --pr --merge --expected-head` 경로만 사용한다.
4. 결과 기록 전 crash는 unknown dispatch를 재관측한다. `merged-verified`이면 완료하고,
   불명확하면 park한다. 무조건 재호출하지 않는다.
5. `done`은 `land=false`인 publish-only 완료와 `land=true`인 delivery 증명 완료를
   구분한다. merge 미확인 상태를 `done`으로 만든 뒤 tick 재발견을 기대하지 않는다.

`live()`의 immutable identity 검증과 새 작업 실행 가능 검증을 분리한다.
binding이 검증된 publication의 status/decision/handoff 관측은 base 이동 뒤에도 가능해야 한다.
이를 모든 parked/done stage의 base 예외로 구현하지 않는다. 새 실행은 기존 base/head
fence를 지키며, 자동 target merge로 풀지 않는다. 완료 receipt의 읽기는 역사적 결과를
반환하지만 새 merge·설치·승인을 발행하지 않는다.

reenter는 proposal을 재적용하지 않고 필요한 fresh approval 기록을 보존한다.
`land-failed` 결정은 `contract.land`, binding, owner, current decision digest를 확인하고,
active adaptive wait와 동시에 실행되지 않게 기존 claim/CAS를 공유한다.
dispatch budget과 wait 횟수는 restart로 초기화하지 않는다.
130은 취소, 75는 경합, 결과 불명확은 재관측 대상으로 구분한다.

[autonomy_contract.rs](../crates/oms-command-autonomy/tests/autonomy_contract.rs)의
draft-PR/reentry fixtures를 확장한다. publish-only 호환성, opt-in 부재, 다른 reviewer/head,
prepare/publish 직후 crash, merge 직후 crash, parked 상태의 base 이동, owner 교체,
proposal 변조, active wait, 중복 wake를 검증한다. 동일 head의 준비·게시·merge 시도가
허용 횟수를 넘지 않고, 관측 실패가 성공이나 새 head로 바뀌지 않아야 한다.

## 5. DL-03: 설치 보류 record 발행

소유자는 `oms-command-landing`이다. merge 사실과 설치 결과는 별도다.
설치 의도가 있었고 CI proof 때문에 보류된 경우만 기록한다.
`--no-update` 또는 명시적 install opt-out을 retry 권한으로 바꾸지 않는다.

저장 위치의 한 제안은 기존 common-dir land store 안의 `pending/install.json`이다.
[notes.rs](../crates/oms-command-landing/src/notes.rs)가 top-level `*.json`을 receipt로
해석하므로 그 namespace에 `pending-install.json`을 추가하지 않는다.
parked round 4의 `pending-install.record`도 이미 그 scan을 피한다는 기록이 있으므로,
파일 이름 변경이나 migration 자체를 미해결 blocker로 남기지 않는다.
실제 branch를 확보해 기존 no-follow read와 lock/CAS를 검토한 뒤 저장 위치를 확정하고,
producer API로만 갱신한다. malformed pending 파일을 receipt로 승격하지 않는다.

필수 binding은 schema, generation, exact merge SHA, canonical destination, remote,
target, origin land request, installation intent, 보류 reason이다.
attempts와 last signed exit code는 mutable 상태다. raw stderr, shell command,
credential, 사용자 경로는 저장하지 않는다. 새 generation만 이전 pending을 대체할 수 있고,
오래된 worker가 새 generation을 삭제하거나 attempt를 증가시킬 수 없다.

merge terminal receipt를 먼저 정확히 저장한다. pending 기록 실패는 별도로 경고하고,
이미 끝난 merge를 `running`이나 “merge 실패”로 남기지 않는다.
pending 기록이 없는데 retry를 예약했다고 보고하지 않는다.
등록은 best effort이며 실패한 등록의 복구는 origin receipt로 확인할 수 있어야 한다.
이 경계는 round 4에서 고쳤다는 기록을 출발점으로 확인하며, 미수정이라고 가정해
같은 구현을 다시 추가하지 않는다.

## 6. DL-04: hourly sweep의 제한된 설치 재시도

[services_collab.rs](../crates/oms/src/services_collab.rs)의 기존 유지보수가 landing crate의
typed retry entrypoint를 호출한다. sweep이 receipt를 직접 스캔하거나 임의 설치 명령을
구성하지 않는다. provider child는 이 작업을 실행할 수 없다.

| 순서 | 검사와 처리 |
|---|---|
| Root | `Git::root`로 canonical repository root를 먼저 확정하고 state store와 install owner에 같은 root 전달 |
| Claim | pending 파일 no-follow bounded read; schema/generation/origin intent 검증; 기존 lock |
| Revalidate | canonical GitHub destination, remote/target, live target tip과 exact merge SHA 일치 |
| Proof | 바로 그 SHA의 full-scope CI 성공; affected CI 또는 PR head의 성공으로 대체하지 않음 |
| Dispatch | 현재 generation의 durable attempt intent 저장 뒤 기존 install owner 호출 |
| Settle | 성공이면 같은 generation만 삭제; 실패면 bounded attempts/last exit 갱신 |

live target이 다른 SHA로 이동하면 오래된 설치를 실행하지 않고 같은 generation만 종료한다.
새 record와 경쟁한 worker는 이를 지우지 않는다. 같은 generation의 실패는 최대 3회다.
CI 대기, lock 경합, paused branch의 rc 76 의미는 설치 실패와 분리해 검증한다.
unknown 결과는 설치 상태 관측으로 먼저 해결한다. 취소 130은 Git transport,
public CI fallback, storage lock, sweep 최상단까지 보존한다.
일반 오류 매핑으로 2 또는 75가 되지 않게 경계별 회귀 테스트를 둔다. 이 error mapping만으로
retry cancellation이 완성되지는 않는다. `check-ref-format`의 거절, `ci::latest`의 `None`,
`after_land`의 rc 0처럼 정상 반환 또는 건너뛰기로 처리하는 경로에서도 cancellable step 뒤
flag를 확인한다. target 이동과 설치 완료를 포함한 **모든 unlink 직전**에도 확인해,
취소를 `Ok(())`로 바꾸거나 취소 뒤 pending 증거를 삭제하지 않는다.

paused `RetryFixture`를 확보한 뒤 현재 [landing_contract.rs](../crates/oms-command-landing/tests/landing_contract.rs)에
최소 회귀 경로를 옮긴다. 먼저 round 4의 미해결 두 동작을 실패하는 fixture로 고정한다.

1. error뿐 아니라 `Ok`/`None`/rc 0 경계에 취소를 주입해 130과 pending 보존을 확인한다.
2. checkout의 하위 디렉터리로 호출해 canonical root의 store와 install target을 함께 사용하며,
   not-applicable을 설치 성공으로 간주해 부모 record를 삭제하지 않음을 확인한다.

병렬 실행 전에 executable stub 작성을 끝내고 이후에는 변경 없이 재사용하도록 fixture를
구성한다. `ETXTBSY`가 난 회차는 PASS로 세지 않으며, 한 번의 로컬 재통과만으로 병렬 검증
실패를 해소했다고 기록하지 않는다. 기존 `land notes` 오염 없음과 best-effort write 회귀도
보존한다. 추가로 symlink/oversize/malformed record, full CI 전/후, target 이동,
generation 교체, 설치 중 crash, attempt cap, child refusal, 각 helper cancellation을 검증한다.
유지보수 fixture는 한 sweep이 동일 설치를 중복 발행하지 않음을 확인한다.

## 7. 구현 순서와 검증

DL-01 → DL-02를 먼저 진행한다. DL-03 → DL-04는 별도 branch에서 진행할 수 있으나
공유 `delivery.rs` 변경은 먼저 합쳐진 head로 다시 검토한다.
DL-03/04는 재개가 허용되는 시점에 parked round 4 diff와 회귀부터 확인하고,
남은 취소·subdirectory 실패를 재현한 뒤 고친다. 이미 수정됐다는 세 항목을 미완료 목록으로
되돌리거나 main의 일반 CI/transport helper 수정만으로 deferred retry까지 완료 처리하지 않는다.
각 구현 PR은 단위별 회귀 테스트, affected gate, root `./verify`, 독립 cross-family
`oms peer-review --gate`를 통과해야 ready 후보가 된다. 이 문서는 통과를 주장하지 않는다.

문서 reference 검증은 `tests/source-distribution-smoke.sh --docs-only`로 수행한다.
실행 코드에는 repository의 Rust 1.99.1과 dependencies, ShellCheck가 필요하다.
실제 merge/install 시험은 fixture 검증과 별도의 명시적 실행 권한 및 동일 SHA 증거가 필요하다.
기능 구현, 로컬 fixture, CI, 실제 환경 확인을 각각 기록하고 완료 조건 충족 시에만 이슈를 닫는다.
