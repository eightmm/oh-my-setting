# 목표에서 결과 확인으로 이어지는 OMS 패널

작성일: **2026-11-26 (KST)**. 이 문서는 이 변경의 코드 경로와 검증 범위를 설명한다.
기존 **목표 → 현재 Main → Leads** 화면을 유지하며, 완료 기준 확인과 결과 읽기,
범위가 붙은 후속 요청 초안과 선택한 결과 공유를 연결한다. 더 살펴보기에서는 기존 읽기 API의
사용량·프로젝트 관계·예상 라우팅·모델 카탈로그를 필요할 때 읽는다.
새로운 scheduler, task 배정 경로 또는 완료 원장을 만들지 않는다.
다른 화면 구성의 합의 이력은 [공통 작업 화면](CONTROL-SURFACE-UX.md)에 남긴다.
그 문서의 모든 로드맵 기능을 이번 변경의 구현 완료 항목으로 해석하지 않는다.

## 사용 흐름과 구현 범위

| 제안 | 현재 구현 | 의미와 경계 |
|---|---|---|
| 목표와 완료 기준 | 목표 아래 repository 완료 기준의 확인 수, 현재 확인이 필요한 task, canonical 다음 단계 요약을 표시한다. 기준·근거·Plan 선택 조건은 접어서 읽는다. | Plan task 완료 수와 완료 기준 수를 합산하지 않는다. unavailable은 0이 아닌 미확인이다. repository 결과를 현재 Main Room만의 성과로 표시하지 않는다. 다음 단계는 설명이며 실행 권한이 아니다. |
| Main·Lead·배정 기록 구분 | 새 작업 시작, Main 대화에서 이어가기, 특정 Lead에게 질문, 배정 기록 보기를 구분한다. | Lead 질문은 읽기 전용 상담이다. readiness 대화가 존재한다는 이유로 canonical Lead task나 worker가 배정됐다고 표시하지 않는다. |
| 일시적인 읽기 실패 | registry가 같은 물리 프로젝트 key를 독립적으로 확인했고 같은 generation이면 마지막 public snapshot을 보존하고 오래된 화면임을 표시한다. | 모든 쓰기를 차단한다. private 답변·설정·요청 초안·승인 버튼은 지운다. key 미확인, alias 대상 변경, 프로젝트·Room 전환에는 private 데이터와 이전 범위의 제어 상태를 보존하지 않는다. |
| 대기와 복구 | 제한된 자동 확인이 끝나면 중지 상태와 수동 확인을 표시한다. Lead별 마지막 turn이 대기 중인지, 새 답변인지, 현재 패널에서 읽었는지 표시한다. | 확인 버튼은 같은 turn의 상태만 읽는다. 불확실한 전송을 새 turn으로 자동 재전송하지 않는다. 답변 중에는 "답하는 중" 줄과 중지 버튼을 보이며, 중지(`oms_stop_lead_message`)는 같은 물리 프로젝트·Lead의 최신 turn에만 취소 요청을 기록하고 결과를 "중지됨"으로 표시한다. 새 답변 표시는 확인된 metadata에만 근거하며 읽음 상태는 현재 패널 메모리 범위다. |
| 입력과 읽기 위치 | Lead 입력은 UTF-8 4,000바이트를 세고, 새 목표는 Lead 선호 prefix를 포함한 최종 2,000자 한도를 센다. Room 새로 고침은 읽던 위치를 유지하고 새 메시지 안내를 제공한다. | 이전 메시지는 명시적으로 더 읽는다. 새 메시지가 도착했다는 이유로 중간을 읽던 사용자를 맨 아래로 이동시키지 않는다. |
| Lead 연결 선택 | 특정 Lead 하나 또는 세 Lead 전체를 명시적으로 연결한다. 미래 방문의 자동 연결 선호는 별도 opt-in으로 저장한다. | 이번 연결 클릭은 미래 자동 실행 선호를 저장하지 않는다. 선호 체크를 켜는 동작도 현재 방문에서 즉시 연결을 실행하지 않는다. |
| 설정과 관측 값 | 다음 메시지에 적용할 요청 설정, catalog 관측 나이, 요청 모델·effort와 해당 답변에서 확인된 모델 증거를 구분한다. 설정 범위와 OMS thread 연속성을 표시한다. Claude·AGY Lead는 직전 turn에서 관측·검증한 native 세션 id만 다음 turn의 resume으로 넘기고(launch·meta receipt에 묶음), Codex와 중지·실패 뒤 turn은 새 세션으로 시작한다. | Lead 상담 설정은 worker로 상속되지 않는다. 계정·failover·사용량을 이 답변에 결합하는 reader는 이번에 추가하지 않았으며 해당 값은 null이고 미확인으로 안내한다. 저장소에 관련 telemetry가 없거나 수집되지 않는다는 뜻이 아니다. |
| 긴 결과 읽기 | Lead 답변, Room 결과, worker 출력은 선택한 뒤에만 byte-bounded 페이지로 읽는다. 잘림, 현재 바이트 범위, 다음 부분, 처음부터 다시 읽기를 표시한다. | 복사는 현재 표시된 부분만 복사한다. 한 번에 전체 원문을 모으거나 화면 밖에서 자동으로 끝까지 읽지 않는다. 파일 경로를 사용자가 입력하는 reader를 추가하지 않는다. |
| 결과에 대한 후속 요청 | 현재 프로젝트·Room에 고정한 상태에서 목표·요약과 확인된 `task`(및 Lead 답변의 `turnId`)를 담은 수정 가능한 초안을 준비한다. 복사 또는 지원하는 호스트의 대화 문맥에 추가하고 Main 대화로 이동할 수 있다. | 문맥 추가는 Main 수신 receipt, 사용자 메시지 전송, 작업 배정, 실행 시작, 완료 승인이 아니다. 이 상태를 성공한 실행으로 표시하지 않는다. |
| 선택한 결과 공유 | 결과 창의 `이 결과로 요청`은 참조만 담은 초안을 준비하고, `발췌문 포함`을 누를 때만 현재 표시된 결과의 앞부분을 UTF-8 4,000바이트 이내로 초안에 붙인다. 사용자가 공유를 누르면 그 발췌문과 수정한 요청 초안만 현재 호스트 대화 문맥에 추가한다. | 공유 전에 같은 물리 프로젝트·Room·Main·결과·task를 다시 확인하고 exact page를 읽는다. 원문 digest·byte 범위·선택 본문이 달라지면 공유하지 않는다. 참조와 초안만 추가하는 동작은 private 본문을 포함하지 않는다. |
| 더 살펴보기 | 사용량과 쿼터, 프로젝트 관계, 예상 라우팅, 모델 카탈로그 중 선택한 화면만 읽는다. 라우팅·카탈로그는 페이지로, 그래프는 노드 선택이나 이름·경로 검색으로 더 읽는다. | 저장소의 최근 사용량을 현재 Room이나 답변의 사용량으로 표시하지 않는다. 0과 미확인, 추출·추정·모호·구조 관계, 모델별 effort와 공급자 단위 effort를 구분한다. 읽기 전용 호스트에서도 사용할 수 있으며 명령 실행이나 index 생성을 요청하지 않는다. |

완료 기준은 공개 projection에서 최대 8개, 기준별 근거는 최대 3개를 표시한다.
Plan 선택 조건은 최대 8개다. 생략이 있으면 일부만 표시한 사실을 안내한다.
완료 기준의 참조는 설명용 opaque 식별자다. 이를 파일 경로나 다운로드·실행 대상에 넣지 않는다.
현재 막힌 이유나 review 대기는 Plan producer의 결과를 사용하며, 화면이 별도 scheduler를 계산하지 않는다.

## 기존 API와 연결

패널 리소스와 두 플러그인 manifest는 `ui://oms/conversation-panel/v38.html`을 사용하며,
이전 버전의 리소스 읽기 별칭을 유지한다.

| 경로 | 추가 입력·출력 | UI 사용 |
|---|---|---|
| `oms_list_projects` | alias별 `projectKeys`, pinned/cwd의 `projectKey` | 마지막 정상 화면과 private 선택의 물리 프로젝트 범위를 확인한다. |
| `oms_panel_snapshot` | `acceptance`, `planReadiness`, `attention`, `nextStep`의 repository projection | 기준 확인 수, 근거 상세, 현재 확인할 일과 다음 단계 설명을 표시한다. |
| `oms_open_lead_conversations` | 선택적인 `providers` 배열; 생략하면 세 provider | 개별 연결과 전체 연결에 같은 endpoint를 쓴다. 반환된 subset만 검증하여 병합한다. |
| `oms_lead_conversation_status` | 공개 `latestTurn`; 명시적인 `answerPage` private read | 마지막 turn 상태와 답변 페이지를 분리한다. full read는 projectKey·Room·provider·leadRequestId·turnId를 고정한다. |
| `oms_stop_lead_message` | exact `projectKey`·`room`·`provider`·`leadRequestId`·`turnId` | 실행 중인 최신 turn에 취소 요청 receipt를 남기고, 이미 끝난 turn에는 아무것도 하지 않는다. 앱 전용 도구다. |
| `oms_read_lead_stream` | exact `projectKey`·`room`·`provider`·`leadRequestId`·`turnId`와 줄 시작 `cursor` | 최신 turn의 owner가 줄 단위로 검사해 남긴 부분 답변(`text`)과 마지막 도구 활동(`tool`), 다음 `cursor`, turn `status`를 private으로 돌려준다. status와 같은 검증을 거치는 앱 전용 읽기 도구다. |
| `oms_lead_settings` / `oms_update_lead_settings` | `scope`, `catalogAgeSeconds`, selection과 lastServed | 다음 메시지 설정과 실제 답변 증거를 구분하고 기존 revision-checked 저장을 유지한다. |
| `oms_panel_chat` | transcript/diff·attempt에 `evidenceCursor`; 이 모드는 exact `projectKey` 필수 | 선택한 Room 결과를 읽는다. public/private projectKey와 Room·participant·attempt·section이 모두 일치해야 표시한다. 기존 메시지·legacy page 읽기는 유지한다. |
| `oms_worker_output` | `answerPage`, private `page` metadata | 확인된 projectKey·Room·Lead attempt·worker attempt 쌍의 원문만 읽는다. |
| `ui/update-model-context` | `oms-followup-draft`의 선택적 `project` 별칭·`goal`·`summary`·선택적 `task`·선택적 `turnId`·`text`; 선택 공유에는 `oms-selected-finding`의 `authority: context-only`·선택적 `project` 별칭·선택적 `task`·선택적 `turnId`·표시용 `source`(`kind`·`summary`)·`selection`·`text` (두 문맥 모두 `projectKey`·`Room`·`owner`와 내부 `source` 식별자·`digest`·`pageCursor`는 생략) | 참조만 추가하는 클릭과 발췌문을 공유하는 클릭을 분리한다. Main 수신이나 실행의 증거로 사용하지 않는다. |
| `oms_panel_usage` | 기존 `repository-recent-attempts` projection | 헤더 아래 사용량 한 줄이 첫 화면 뒤 한 번 읽고, 더 살펴보기의 사용량 화면은 매번 새로 읽어 한 줄 값도 갱신한다. 공급자 관측·쿼터 창·최근 시도의 보고된 값과 출처를 표시한다. |
| `oms_panel_project_graph` | 기존 `node` 또는 `query`, `limit: 20`, `depth: 2` | 노드와 confidence가 붙은 관계를 표시하고, 선택한 노드 주변이나 검색 결과만 다시 읽는다. |
| `oms_panel_git_status` | 기존 git·GitHub projection | 더 보기의 PR · CI를 펼칠 때만 읽는다. |
| `oms_panel_work_items` | 기존 Plan 작업 projection | 더 보기의 작업을 펼칠 때 읽고, 결과 기록의 작업 제목에 재사용한다. |
| `oms_panel_tui_view` | 기존 `view: routes`·`modelcatalog`·`results`, `page` | 최대 20행의 카드를 표시하고 이전·다음 페이지를 명시적으로 읽는다. 예상 라우팅과 캐시 관측의 한계를 함께 표시한다. |

답변은 private `_meta` 경로로 전달하며 초기 public snapshot에 본문을 넣지 않는다.
페이지는 scope와 원문 digest에 결합한다. UI는 바이트 길이·offset 연속성·전체 크기·digest·cursor를
검증하고, 다른 원문 또는 범위의 응답이면 표시된 private 본문과 복사·후속 요청 제어를 지운다.
프로젝트 전환 뒤 늦게 도착한 응답도 이전 본문을 되살리지 않는다.

패널 메모리의 후속 초안은 서버·reader가 확인한 `projectKey`·`Room`·`owner`와 Lead
(`participant`·`operation`·`turnId`) 또는 worker·Room attempt 쌍에 고정해 활성 범위와 `task` 귀속만
검증한다. 선택한 결과의 `task`는 같은 물리 프로젝트·Room의 정확한 worker·attempt 또는 Lead
operation과 연결된 값만 넣으며, 확인되지 않으면 생략한다. 결과를 선택하지 않은 일반 초안은 현재
attention `task`를 사용할 수 있다.
호스트에 전달하는 `oms-followup-draft` 문맥(선택적 `project` 별칭·`goal`·`summary`·선택적 `task`·선택적
`turnId`·`text`), `oms-selected-finding` 문맥(`authority: context-only`·선택적 `project` 별칭·선택적 `task`·선택적
`turnId`·`source`의 `kind`와 표시용 `summary`·`selection`·`text`), 복사 가능한 초안 본문(선택적 `Turn: …`·선택적
`Task: …`·목표 요약·항목 요약)에는 `projectKey`·`Room`·`owner`와 내부 `source` 식별자
(`provider`·`participant`·`leadRequestId`·`operation`·`leadAttempt`·`workerAttempt`·`attempt`·`format`),
전체 원문 `digest`, `pageCursor`를 의도적으로 넣지 않는다.
초안은 전환·실패 시 비우는 패널 메모리이며 새로운 영구 receipt가 아니다.

선택 공유의 `selection`에는 포함한 발췌문 `text`, 원문의 0부터 시작하는 UTF-8 byte `offset`,
`bytes`, `totalBytes`, `truncated`, 원래 표시된 부분의 `displayedBytes`, 선택 발췌문의 `excerptSha256`가
포함된다. UI 범위 표시는 사람이 읽는 1부터 시작하는
byte 번호다. 문자열 중간을 자르지 않으므로 한도에 맞춘 실제 바이트 수는 4,000보다 작을 수 있다.
패널 메모리의 private `draft.source`는 공유 직전 재검증을 위해 exact worker 쌍, Room attempt 또는 Lead의
`Room`·`participant`·`operation`·`leadRequestId`·`turnId`, 전체 원문 `digest`, Lead 답변의 검증한
`pageCursor`를 보존하되 모델 문맥에는 내보내지 않는다.
사용자가 아직 보지 않은 다음 페이지나 private transcript의 다른 메시지는 공유하지 않는다.

공유는 읽기 전용·오래된 화면·문맥 기능이 없는 호스트에서 사용할 수 없다.
공유 직전에 registry와 snapshot을 확인하고, 같은 원문 페이지를 다시 읽은 뒤 현재 범위를
한 번 더 확인한다. 대기 중 프로젝트·Room·원문·task·요청 초안이 바뀌거나 패널이 닫히면
문맥 업데이트를 취소한다. 호스트가 text 형식만 지원하면 동일한 선택 payload를 text로 보낸다.
원문과 선택 발췌문의 해시는 서로 다른 검증 값이며, 해시나 cursor 자체가 실행 권한을 주지 않는다.
공유 버튼은 별도의 Plan 준비·실행 도구를 호출하지 않는다.

v33 화면 정리는 같은 데이터를 덜 겹치게 보여 준다. 상태 색은 결정 필요(`blocked`·입력·review·승인 대기)와
실패(`failed`·`timed_out`·`guard_stop`·`rejected`·`interrupted`·`orphaned`)를 나누고, 아바타 점은
실패 › 결정 › 작업 중 › 연결 › 대기 순으로 하나만 고른다. 진행 막대는 완료 기준이 있으면 기준을,
없을 때만 Plan task를 그리며, 기준 목록 전체가 공개된 경우에만 기준별 칸을 나눈다.
Lead 연결 설정은 접힌 메뉴로 옮기고, 결과 미리보기 대신 결과 창 안의 요청 버튼을 쓴다.

더 살펴보기의 세 읽기 도구는 실제 `chatgpt-panel` profile에서 app에 공개되어 있고
`readOnlyHint`를 갖는다. 페이지를 열거나 항목을 바꿀 때만 호출하며, 읽기 전후 registry의
물리 프로젝트 key를 확인한다. 화면·프로젝트·Room 전환 뒤 늦은 응답은 표시하지 않는다.
허용한 필드만 이름을 붙인 카드로 보여 주며 raw JSON이나 진단 응답을 그대로 펼치지 않는다.

v35는 남은 사용량을 헤더 바로 아래 한 줄로 줄이고, Leads 아래에는 더 보기만 둔다.
사용량은 첫 화면이 그려진 뒤(초기 `_meta` 화면 포함) 1.5초에 한 번 읽고, 자동 새로고침은 다시 읽지 않는다.
기록된 창이 있는 공급자만 마크와 가장 많이 쓴 창의 남은 비율로 보이며, 20% 이하는 경고 색, 오래된 값은 "오래됨"을 붙인다.
창이 없는 공급자는 빼고 0%로 그리지 않으며, 모두 없으면 "기록 없음" 한 마디만 둔다.
한 줄을 누르면 더 살펴보기의 사용량 화면(창별 사용·초기화 시각·출처)이 열리고, 닫으면 한 줄로 초점이 돌아온다.
Claude 창은 증명된 Main·Lead 판독이 없을 때 이 호스트에서 Claude Code가 직접 남긴 기록 중 아직 초기화되지 않은 가장 새 창을 보인다.
출처는 statusline HUD 캐시(`ctx-*.json`)와 Claude Code의 `/usage` 캐시(`~/.claude.json`의 `cachedUsageUtilization`, `CLAUDE_CONFIG_DIR`가 있으면 그 아래)이며,
이 사용자가 소유하고 다른 사용자가 쓸 수 없는 단일 링크 일반 파일만 읽는다. 표시 전용이라 라우팅·계정 순위에는 쓰지 않고, 계정 식별자를 내보내지 않으며,
어느 계정의 기록인지 구분하지 않는다. 데스크톱 앱은 두 기록을 갱신하지 않으므로 CLI의 statusline이나 `/usage`가 마지막으로 남긴 값이 오래됨과 함께 보인다.

v35는 상태 문구도 정리한다. 일부만 관측된 스냅샷은 경고 줄 대신 관측 시각 옆의 "일부"로 표시하고,
수집 실패(degraded)만 상단 경고 줄을 쓴다. 승인 목록이 비었는데 일부만 읽혔으면 경고 카드 대신 작은 한 줄로 둔다.
완료 기준을 모르면 진행 줄에 부정 문장을 쓰지 않고 근거 화면에만 남기며, 배정 기록이 확인되지 않은 Lead에는 칩을 붙이지 않는다.
권한·수신 고지 문구는 뜻을 유지한 채 "사실 · 다음 행동" 한 줄 형식으로 줄였다.

v36은 더 보기에 작업과 결과 기록을 더해 PR · CI, 작업, 결과 기록, 더 살펴보기를 둔다.
더 보기의 세 구역은 처음 펼칠 때 기존 읽기 도구를 한 번 호출하고, 같은 범위(세대·프로젝트·물리 key·Room)
안에서는 결과를 재사용한다. 읽은 뒤 registry의 물리 key를 다시 확인하고, 범위가 바뀌면 캐시를 비우고 접는다.
PR은 실패 › 진행 › 통과 순으로 정렬하고 실패한 check 이름을 최대 3개 보이며, GitHub 정식 URL과 같을 때만
링크로 연다. 호스트가 도구 호출을 거부하면 사용량과 더 보기는 읽지 않는다. 작업은 상태별로 묶고 완료는 기본으로 숨기며, 알 수 없는 상태는 기타로 둔다.
결과 기록은 단계 네 칸을 그리고 화면 읽기용 문장을 함께 붙이며, 제목은 작업 목록에서 가져오고 없으면 ID를 쓴다.
작업의 결과 메모는 상태와 섞이지 않게 "결과 · 검증 통과"로 쓴다.
패널 HTML 크기 예산(`native.rs`의 `PANEL_BUDGET`)은 256 KiB다. 호스트 제한이 아니라, 서버가 들여쓰기를 지워 보내던 시절의
240 KiB 예산을 원문 그대로 보내는 지금에 맞춰 한 번 올린 값이다. v38은 이 중 약 256 KB를 쓰므로,
#631의 새 목표 창은 기존 화면에서 공간을 먼저 줄인 뒤에 넣는다.
그 첫 단계로 provider 로고 SVG 세 개를 base64 대신 URL 인코딩으로 넣어 그림은 그대로 두고 약 3 KB를 되찾았다.

v37은 Lead 대화를 native 대화창처럼 바꾼다. 답변을 Markdown으로 그리고, 답하는 동안 "답하는 중" 줄과 중지 버튼을 보이며,
Enter로 보낸다. Claude·AGY Lead는 확인된 native 세션을 이어 쓰고, 설정 메뉴가 다음 메시지가 이어질 세션을 보여 준다.

v38은 Claude Lead의 답을 쓰는 중에 보여 준다. owner가 `--include-partial-messages` stream을 줄 단위로 outbound 검사해
`lead-stream.jsonl`에 남기고, 패널은 답하는 동안 약 1.2초마다 `oms_read_lead_stream`으로 이어 읽어 "답하는 중" 줄 위에 Markdown으로 그린다.
도구를 쓰면 그 줄에 "Claude · Read AGENTS.md"처럼 마지막 활동을 보인다. 검사에 걸린 줄부터는 더 내보내지 않으며,
turn이 끝나면 부분 답을 지우고 확인된 답변으로 바꾼다. AGY는 한 번에 답을 내므로 "답하는 중" 줄만 보인다.
확인된 native 세션을 이어 쓰는 turn에는 OMS 대화 기록을 다시 붙이지 않고 새 메시지만 보낸다. 새 세션(Codex, 첫 turn, 중지·실패 뒤)은 기록을 붙인다.

v44는 새 목표 창의 새 Main 선택을 2×2 라디오 카드(Codex, Claude, AGY, Pi)로 바꾼다. 카드마다 모노그램, 이름, 주간 한도 한 줄을 둔다.
한도는 남은 사용량 줄과 같은 `oms_panel_usage` 캐시를 쓰고, 캐시가 없을 때만 창을 열면서 한 번 읽는다.
"주간 {n}% 남음 · {나이}"로 쓰고 20% 이하는 warn 톤이며, 주간 값이 없으면 "한도 미확인"으로 두고 0으로 그리지 않는다.
Lead 체크박스는 44px 칩으로 보이고, 주 버튼은 "{선택한 Main}로 새 Main 시작"이며 그 아래에 현재 Main을 그대로 두고 이슈를 다시 확인한다는 줄을 둔다.
v45는 작업 목표 입력을 3줄 textarea로 넓힌다. 목표는 여전히 한 줄 문장이라 Enter는 제출하고, Shift·Alt+Enter도 줄을 바꾸지 않으며, 한글 조합 중 Enter는 건드리지 않는다.
v46은 Lead 카드를 전체 패널 세션 뷰로 열어 native CLI처럼 다룬다. 상단 세션 바(읽기 전용/실행·편집 모드 전환, 모델·추론 배지, native 세션 resume CLI 복사), 실시간 도구 로그(`tools` 배열), `/new`·`/mode`·`/model`·`/stop`·`/clear`·`/help` 슬래시 명령을 제공한다.
v47은 Main을 맡은 Lead를 Lead 목록의 한 카드로 보여 준다. 그 카드에는 Main 배지와 Main 대화·직접 워커가 있고, 같은 provider의 Lead 연결·열기 버튼은 숨긴다. Main 행에서는 메시지 보내기(쓰기 모드 포함)·중지·스트림·설정을 서버가 거부하고 기존 Main 대화를 쓰게 한다.

## 검증과 남은 확인

프런트엔드의 기존 `node:test` + VM/DOM fixture를 확장했다.
다음 명령으로 88개 테스트를 실행한다(목표·결과 흐름의 70개를 확장하고 선택 공유·더 살펴보기·첫 화면 12개, v33 화면 정리 2개, v34 더 보기·v35 사용량 한 줄 2개, v37 Lead 대화 1개, v38 Lead 스트리밍 1개 시나리오 추가).

```sh
node --test crates/oms-mcp-server/tests/conversation-panel.test.mjs
```

추가 회귀 범위는 같은 물리 프로젝트에서만 public stale 보존, stale 쓰기 차단,
alias 재매핑·프로젝트 전환·늦은 응답의 private purge, 전송 중복 방지와 같은 turn 복구,
개별 Lead 선택과 미래 자동 연결 분리, 부분 완료 기준과 Plan 구분, 긴 기준·다음 단계 문구,
UTF-8 한도·목표 prefix, Room 읽기 위치, 긴 원문의 scope/digest 검증,
공백만 있는 중간 페이지를 지나 끝까지 읽기, 다른 Room attempt 또는 물리 projectKey 응답 거부,
초안 본문·문맥에서 내부 식별자 생략과 확인된 요약·turn·task 전달, 서로 다른 worker·Lead 결과의 task 귀속과 미확인 task 생략이다.
선택 공유는 worker·Lead·Room의 실제 출력 버튼·`이 결과로 요청`·`발췌문 포함`·공유 버튼으로 검증하며, 발췌문 포함 전에는 선택 초안을 만들지 않는 것과 참조 초안의
private 본문 비노출, 멀티바이트 발췌 한도·두 해시·byte 범위, 변경된 원문·물리 key·Room·task·초안
거부, teardown과 늦은 응답, 문맥 기능이 없는 호스트에서 발췌문 포함 숨김, text-only 호스트를 포함한다. 더 살펴보기는 실제 광고된 입력 모양,
초기 호출 없음, 선택 화면만 읽기, 페이지 이동·그래프 주변·검색, 미확인 그래프와 0의 구분, null과 0, 읽기 전용 모드,
view·alias·프로젝트 race와 잘못된 응답의 폐기를 검증한다.

이 fixture는 실제 브라우저의 layout·scroll 계산·접근성 트리와 native host capability를 대체하지 않는다.
320px와 736px의 실제 브라우저 렌더, 키보드·스크린리더 상호작용,
실제 호스트의 문맥 추가·clipboard·native Main 열기, 실제 provider 응답의 전체 경로는
이 변경에서 live 검증하지 않았다. 브라우저 runtime 설치는 CDN 접근 문제로 완료되지 않았다.
제품 dependency나 새 CI job은 추가하지 않았다.
Rust reader/projection과 저장소의 `./verify` 결과는 해당 변경의 검증 기록에서 별도로 보고한다.

Lead 답변은 DOM 노드만 쓰는 Markdown(제목·목록·코드 블록·인라인 코드·굵게)으로 표시하고, Enter로 보내며 Shift+Enter로 줄을 바꾼다.
답변 스트리밍과 도구 사용 표시, Lead 쓰기 권한, artifact 다운로드,
GitHub Projects 전체 동기화와 새로운 dashboard 탭은 이번 구현 범위가 아니다.
이 제한을 다른 로드맵 항목의 구현 완료로 표시하지 않는다.
