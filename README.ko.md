<p align="center"><img src="docs/assets/hero-providers.png" alt="oh-my-setting의 Rust 기반 OMS 허브가 산호색 픽셀 문양의 Claude Code, 청보라색 터미널 구름의 Codex, 다색 궤도의 Antigravity를 연결하는 모습" width="100%"></p>

<p align="center">
  <a href="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml"><img src="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/rust-1.99.1-orange" alt="Rust 1.99.1">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20WSL2-0ea5e9" alt="Linux, macOS, WSL2의 Windows">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-22c55e" alt="MIT license"></a>
</p>

<p align="center"><a href="README.md">English</a></p>

**oh-my-setting (`oms`)**은 네이티브 CLI의 계획, 편집, 도구 사용을 그대로 두고 세션 복구, 권한과 예산, 선택적 모델 간 협업, 검증 기록을 연결하는 Rust 기반 협업 환경입니다.

---

## OMS로 할 수 있는 일

| 작업 | OMS 명령과 동작 | 안내 문서 |
|---|---|---|
| **프로젝트 세션 시작하기** | 터미널에서 `oms`를 실행하면 Codex, Claude Code, Antigravity(Agy), Codex 게이트웨이를 쓰는 Pi 중 선택한 세션만 시작합니다. Main은 사용자가 대화하는 세션입니다. 선택 사항인 Board에서 기록된 호출, 쿼터, 사용량을 봅니다. Codex 데스크톱과 ChatGPT Work에서는 `@OMS`로 제어하고 다른 앱에서는 읽기 전용 화면을 봅니다. | [터미널 패널](docs/TERMINAL-PANEL.md) · [호스트별 지원](#하나의-패널-모든-호스트) |
| **직접 작업하거나 병렬로 진행하기** | CLI가 직접 계획하고 편집하며 기본 도구와 서브에이전트를 사용합니다. 별도 worktree에서 한정된 범위를 수정하려면 `oms peer-delegate`를 사용합니다. `oms panel --routes`로 역할별 프리셋도 확인할 수 있습니다. | [네이티브 협업](docs/NATIVE-COLLABORATION.md) · [계정](docs/TERMINAL-PANEL.md#provider-accounts) |
| **독립 자문과 리뷰 받기** | 승인된 체크아웃에서는 `oms consult --auto --async`로 질문합니다. 명시적인 요청에는 대화를 이어가는 `oms consult`, 답변을 비교하는 `oms peer-ask --debate 1`, diff를 검토하는 `oms peer-review`를 쓸 수 있습니다. 받은 의견은 코드와 대조합니다. | [에이전트 협업](docs/COMPONENTS.md#asking-other-agents) |
| **프로젝트 의도를 기록하고 영향 범위 찾기** | `oms init`으로 프로젝트 정책을 구성하고, 합의한 범위·결정·검증 조건을 `PROJECT.md`에 기록합니다. `oms graph project`로 심볼·의존 관계·영향 경로를 찾고, `oms runtime context`로 필요한 작업 맥락을 제한된 분량으로 구성합니다. | [프로젝트 맥락](docs/PROJECT-CONTEXT.md) · [그래프 안내](docs/GRAPH-ENGINEERING.md#project-graph) |
| **계획을 추적하고 인수인계하기** | `oms agent-plan`은 의존 관계와 검토 상태를 추적합니다. `oms inbox`와 `oms state dashboard`에서 확인이 필요한 일을 찾고, `oms agent-task`, `oms journal`, `oms session-handoff`로 재개 메모·작업 이력·세션 요약을 남깁니다. | [계획](docs/COMPONENTS.md#plans-and-bounded-autonomy) · [상태와 인수인계](docs/COMPONENTS.md#state-memory-and-handoff) |
| **변경을 검증하고 게시하기** | `oms patch-admit`과 `oms patch-land`로 위임 패치를 검사하고 적용합니다. `oms land`는 커밋된 변경을 검증한 뒤 승인된 GitHub pull request를 열고 CI 결과를 기다립니다. 병합은 `--merge`를 줄 때만 합니다. `oms draft-pr`는 권한이 승인되면 검증한 HEAD를 draft PR로 게시합니다. | [검증과 릴리스](docs/COMPONENTS.md#verification-and-release) |
| **OMS 설치와 유지 관리하기** | 필요한 기능 프로필을 선택하고, `oms status`와 `oms doctor`로 구성을 점검합니다. `oms update`로 갱신하고, `oms uninstall`로 관리 대상 설정을 복원합니다. | [설치와 업데이트](docs/INSTALL.ko.md) |
| **선택 기능으로 작업 확장하기** | `oms runtime`으로 작업 근거, 실험, 지원되는 실행 백엔드를 사용합니다. `oms recipe`와 `oms autopilot`은 명시적으로 선택한 워크플로를 실행합니다. 연구·HPC 도구는 데이터셋 검사, 로컬 큐, 원격 SSH 대상, Slurm 제출과 실행 기록 대조를 지원합니다. `oms harness`는 Pi와 Claude Code에서 Codex 추론을 사용할 수 있는 실험적 브리지를 제공합니다. | [런타임](docs/OMS-RUNTIME.md) · [레시피](docs/RECIPES.md) · [ML과 HPC](docs/COMPONENTS.md#ml-and-hpc-components) · [대체 하네스](docs/CODEX-HARNESSES.md) |

---

## 빠른 시작

```bash
curl -fsSL https://raw.githubusercontent.com/eightmm/oh-my-setting/main/install.sh | bash
```

Git 저장소에서 `oms`를 실행하고 사용할 네이티브 CLI 하나를 고릅니다. tmux Board도 필요하면 `oms panel --layout split`을 실행합니다. 프로젝트 디렉터리에서 Codex, Claude Code 또는 Antigravity를 열고 **“이 프로젝트 시작해줘.”**라고 요청해도 됩니다.

| 호스트 | 요구 사항 |
|---|---|
| **Linux (glibc, Ubuntu 20.04+)** | Bash 5.0+와 `curl`. `git`, `tar`, `gzip`, `find`가 없으면 설치기가 root 또는 sudo 권한으로 추가할 수 있습니다. |
| **macOS** | Bash 5.0+ (`brew install bash`), `curl`, Command Line Tools (`xcode-select --install`). |
| **Windows (WSL2)** | WSL2 Linux 파일시스템 내부의 glibc 배포판 (네이티브 Git Bash / MSYS2 미지원). |

OMS는 `~/.local/bin/oms`에서 네이티브 Rust CLI로 실행됩니다. 핵심 명령에는 시스템 Python 설정이 필요 없습니다. 기본 `core` 설치는 코딩 에이전트 provider 하나를 구성하며, 관리 패널은 tmux를 사용합니다. [설치 안내](docs/INSTALL.ko.md)

에이전트 앱에서도 같은 OMS 패널을 볼 수 있습니다. [하나의 패널, 모든 호스트](#하나의-패널-모든-호스트)를 참고하세요.

<details>
<summary>설치 시 구성되는 항목</summary>

- **전역 규칙**은 provider의 설정 파일을 OMS 공유 규칙에 연결합니다. 기존 파일은 `<파일>.backup.<타임스탬프>`로 백업하여 `oms uninstall`에서 복원할 수 있게 합니다.
- **Provider 연동**은 provider와 설치 옵션에 따라 지원되는 스킬, 훅, HUD, 플러그인과 MCP 서버를 구성합니다.
- **네이티브 CLI**는 `~/.oh-my-setting` 관리 체크아웃과 `~/.local/bin`의 실행기를 사용합니다.
- **예약 업데이트**는 대상 SHA의 CI 성공을 요구하며 로컬 수정 사항을 보존합니다. 설치 시 `--no-auto-update`를 지정하면 일정을 등록하지 않습니다. [업데이트 정책](docs/INSTALL.md#verification-policy)

</details>

```bash
oms doctor       # 하네스 연결 상태 및 provider 점검
oms update       # 설정된 ref를 따라 OMS 설치 갱신
oms uninstall    # 관리 링크 정리 및 백업된 기존 설정 복원
```

---

## 하나의 패널, 모든 호스트

oh-my-setting의 목표는 어느 에이전트에서 일하든 따라오는 하나의 프로젝트 패널입니다. Rust 런타임이 프로젝트 상태(목표, 계획, 시도, 리뷰, 사용량)를 관리하고 Git·GitHub 상태는 그때그때 읽으며, 모든 호스트는 따로 사본을 두지 않고 OMS에서 화면을 그립니다. 터미널에서는 `oms panel --layout split`으로 Main 선택·전환, provider 개요, 쿼터, 결과 리더를 갖춘 전체 Board를 엽니다([터미널에서](#터미널에서) · [안내](docs/TERMINAL-PANEL.md)). 에이전트 앱은 `oms mcp-server`에서 MCP App으로 패널을 받고, Claude Code pane은 같은 머신의 OMS를 직접 읽습니다.

`oms --version`으로 런타임과 기본 제공 플러그인의 공통 릴리스 번호를 확인할 수 있으며, 패널 리소스 이름 끝의 버전 번호는 화면 캐시를 구분합니다. 훅과 패널 플러그인은 별도로 동작하므로 훅을 켜지 않아도 패널을 사용할 수 있습니다.

### 플러그인과 연동

| 플러그인 또는 마켓플레이스 항목 | 호스트 | 추가되는 기능 | 설치 방법 | 매니페스트 |
|---|---|---|---|---|
| **`oms@oh-my-setting-local`** | Codex 데스크톱, ChatGPT Work (로컬 OMS) | 대화형 [MCP App 패널](docs/assets/oms-chat-panel.png)과 `@OMS`(`oms-connect`, `oms-project` 스킬): 대화에서 세션 선택, 목표 전달, 호출 추적, 승인 결정 | 마켓플레이스: 저장소 루트 카탈로그를 가져온 뒤 **OMS** 설치 ([안내](docs/DASHBOARD.md#oms-in-codex-and-chatgpt-work)) | [`plugins/oms/plugin.json`](plugins/oms/plugin.json) · [`.agents/plugins/marketplace.json`](.agents/plugins/marketplace.json) |
| **`oms@oms-ssh`** | Codex 데스크톱, ChatGPT Work (SSH 원격 OMS) | `oms-runtime` OpenSSH 호스트 별칭으로 연결하는 동일한 대화형 [MCP App 패널](docs/assets/oms-chat-panel.png)과 `@OMS` | 마켓플레이스: 카탈로그 경로 `plugins/oms-ssh`를 가져온 뒤 **OMS** 설치 ([안내](docs/DASHBOARD.md#oms-in-codex-and-chatgpt-work)) | [`plugins/oms-ssh/oms/plugin.json`](plugins/oms-ssh/oms/plugin.json) · [`plugins/oms-ssh/.agents/plugins/marketplace.json`](plugins/oms-ssh/.agents/plugins/marketplace.json) |
| **`oms-panel`** (`plugins/oms-app`) | Claude Desktop, Antigravity App 2.34+ | 읽기 전용 [MCP App 패널](docs/assets/oms-chat-panel.png)(프로젝트, Board, Git·GitHub, 사용량, 명령 목록)을 인라인·확장 또는 허용된 환경의 사이드 패널로 표시. 기본 설정은 `oms-runtime` SSH 사용 | 수동: Claude Desktop에 `mcp_config.json`의 `oms-panel` 추가, 또는 Antigravity App에 `plugins/oms-app` 설치 ([안내](docs/DASHBOARD.md#claude-and-antigravity)) | [`plugins/oms-app/plugin.json`](plugins/oms-app/plugin.json) · [`plugins/oms-app/mcp_config.json`](plugins/oms-app/mcp_config.json) |
| **`oms-panel@oh-my-setting`** | Claude Code v2.1.287+ | `oms state dashboard --json`으로 그리는 대화 옆 읽기 전용 `oms-panel` pane (`/oms-panel`) | 마켓플레이스: `claude plugin marketplace add eightmm/oh-my-setting` 실행 후 user 범위로 `claude plugin install oms-panel@oh-my-setting` (또는 로컬 `claude --plugin-dir plugins/claude-code`; [README](plugins/claude-code/README.md)) | [`plugins/claude-code/.claude-plugin/plugin.json`](plugins/claude-code/.claude-plugin/plugin.json) · [`.claude-plugin/marketplace.json`](.claude-plugin/marketplace.json) |
| **`oh-my-setting@oh-my-setting-local`** | Codex CLI, Codex 데스크톱 | 하네스 훅(`OMS Hooks`): 세션 인수인계, 권한 검사, 선택적 협업 제안, 라이프사이클 카운터 | 설치기: `codex`가 `PATH`에 있으면 자동 등록 ([설치 안내](docs/INSTALL.ko.md)) | [`plugins/oh-my-setting/.codex-plugin/plugin.json`](plugins/oh-my-setting/.codex-plugin/plugin.json) · [`.agents/plugins/marketplace.json`](.agents/plugins/marketplace.json) |
| **`oh-my-setting`** (`plugins/antigravity`) | Antigravity CLI, Antigravity IDE | MCP 기반 하네스 상태: 작업 패킷, 실패 원장, 인수인계 요약, Work Journal | 설치기: Antigravity가 있으면 자동 설치 ([설치 안내](docs/INSTALL.ko.md)) | [`plugins/antigravity/plugin.json`](plugins/antigravity/plugin.json) |
| **`oms-skills@oh-my-setting`** | Claude Code (플러그인 전용 스킬 환경) | 선택적 공유 `oms-*` 스킬 번들. `oms` 설치가 필요하며, 일반 설치에서는 링크된 스킬이 두 번 보이므로 불필요 | 마켓플레이스(수동, 선택): `claude plugin marketplace add eightmm/oh-my-setting` 실행 후 `claude plugin install oms-skills@oh-my-setting` ([참고](docs/COMPONENTS.md#local-skills-and-optional-bundle-operations)) | [`.claude-plugin/marketplace.json`](.claude-plugin/marketplace.json) |

### 터미널에서

터미널에서 `oms`를 실행하고 CLI를 하나 고릅니다. `OMS_PANEL_MAIN`으로 미리 선택할 수도 있습니다.
Room이나 Plan을 만들지 않고 바로 편집하고 네이티브 하위 에이전트를 쓸 수 있습니다.
Room 소유권과 tmux Board가 필요하면 `oms panel --layout split`을 사용합니다.
`oms panel --reopen`은 기존 Board를 복원합니다. [시작과 복구](docs/TERMINAL-PANEL.md#default-main-selection)

검증된 관리 Codex Main에서는 Board의 `s`로 AGY 등 대상을 고르고 `Y`로
확정합니다. 프로세스 확인이 가능한 Linux에서는 Claude도 Board 안내에 따라
전환할 수 있습니다. AGY, Pi와 그 밖의 Claude 환경에서는 현재 세션을 종료한 뒤
시작 메뉴에서 다음 CLI를 고릅니다. [Main 전환](docs/TERMINAL-PANEL.md#swap-the-main)

**Direct work**에는 Main이 직접 맡긴 호출이 보이고(Enter로 결과 열기),
**Needs you**는 입력을 기다리는 항목을, `w`는 보고된 주간 쿼터를 보여 줍니다.
근거가 없는 값은 미확인으로 둡니다. Board만 보려면 `oms panel --watch`를
실행합니다. [패널 조작법](docs/TERMINAL-PANEL.md#keys)

`oms list`는 일상 명령을, `oms list --all`은 전체 목록을 보여 줍니다. [명령 목록](docs/COMPONENTS.md) · [명령 변경 안내](docs/COMPONENTS.md#command-migration)

<p align="center"><img src="docs/assets/panel-board.svg" alt="주간 쿼터, 목표 진행률, Main 세션, attention 항목, provider별로 묶인 Codex·Claude·Antigravity 활동을 보여 주는 OMS 패널 보드" width="100%"></p>

<details>
<summary>MCP App, 결과 리더 및 대시보드 미리보기</summary>

- **MCP App 패널 (`oms mcp-server`)**에서 Codex 데스크톱, ChatGPT Work, Claude Desktop, Antigravity App 안에서도 같은 프로젝트 목표, 배정된 계획 작업, 결과 유무와 프로젝트 지도를 봅니다.

<p align="center"><img src="docs/assets/oms-chat-panel.png" alt="프로젝트 목표, 배정된 작업, 결과 유무와 프로젝트 지도를 보여 주는 OMS MCP App 패널" width="570"></p>

- **결과·diff 리더**에서 보관한 요약, 변경 파일, 마스킹된 diff와 캡처가 있는 대화 기록을 엽니다.

<p align="center"><img src="docs/assets/panel-results.svg" alt="Summary부터 Transcript 탭, 검증 실패 결과, 완료된 작업 요약을 보여 주는 OMS 패널 결과 리더" width="100%"></p>

- **프로젝트 대시보드 (`oms state dashboard`)**에서 목표, 계획 준비 상태, 최근 시도, 다음 명령을 확인합니다. [대시보드 안내](docs/DASHBOARD.md)

<p align="center"><img src="docs/assets/dashboard.svg" alt="관측 상태, 목표, 계획, 라이프사이클 시도, 아티팩트 기록, 리뷰 게이트와 수락 기준을 보여 주는 OMS 대시보드" width="100%"></p>

</details>

---

## 동작 방식

<p align="center"><img src="docs/assets/panel-graph.svg" alt="주간 쿼터, Main 세션, attention 항목, 연결된 빌더·리뷰어·검증기 작업 기록을 보여 주는 OMS 패널 관계 화면" width="100%"></p>

1. **목표를 합의합니다.** 새 프로젝트는 에이전트와 짧게 요구 사항을 확인할 수 있습니다. 기존 저장소에서는 프로젝트 정책, 코드, 남겨 둔 상태를 먼저 읽습니다. 합의한 제약과 완료 검사는 `PROJECT.md`에 남깁니다.
2. **네이티브 CLI에서 작업합니다.** 직접 조사하고 편집하고 검사합니다. 병렬 작업이 유용하면 수정 경로가 겹치지 않도록 범위를 정합니다. `oms peer-delegate`는 기본적으로 `${XDG_CACHE_HOME:-$HOME/.cache}/oh-my-setting/worktrees` 아래 격리된 Git worktree를 씁니다.
3. **결과를 검증합니다.** 영향 범위에 맞는 검사를 돌리고 변경에 필요한 독립 리뷰를 요청합니다. 위임 패치를 적용하기 전에 배정 범위와 검증 근거에 맞는지 확인합니다.
4. **게시하고 넘겨줍니다.** 검증한 변경은 `oms land`로 승인된 pull request로 게시하고, 병합은 요청받았을 때만 `--merge`로 합니다. 다음 세션이 이어받을 수 있도록 검증·반영 근거와 남은 일을 저널이나 인수인계 기록에 적습니다.

<details>
<summary>자주 쓰는 요청 예시</summary>

```text
이 프로젝트 시작해줘.
지금 diff를 peer review 해줘.
세 모델에게 토론 1라운드로 물어봐: vector DB와 pgvector 중 뭐가 나아?
codex에게 맡겨줘: scripts/train.py에 입력 검증 추가.
확정된 PROJECT.md를 구현부터 Draft PR까지 진행해줘.
학습 전에 이 데이터셋의 group split 누수를 확인해줘.
Slurm job 12345가 끝나면 로그를 요약해서 알려줘.
oh-my-setting 업데이트하고 doctor 다시 돌려줘.
```

</details>

---

### 작업 중 동료에게 물어보기

일반 작업과 자동 자문에는 OMS Plan, 역할 지정, 패널이 필요 없습니다.
현재 체크아웃에서 읽기 전용 자문을 허용하려면 사용자가 본인 터미널에서
공급자와 모델, 호출 한도를 정합니다. `MODEL`에는 계정에서 사용할 수 있는
모델 ID를 넣습니다. 질문하는 쪽과 다른 공급자를 선택합니다. 상대 모델은 별도
worktree에서 **추적 중인 파일과 그 파일의 로컬 변경**을 읽을 수 있습니다.

```bash
oms consult --allow-auto --share-project --to claude:model=MODEL --max-calls 4
oms consult --auto-status
```

에이전트는 `oms consult --auto --async --request-id parser-1 --prompt "어떤 입력에서 파서가 실패하나요?"`로
질문을 보내고 작업을 이어 갑니다. 같은 세션에서
`oms consult --result --request-id parser-1`로 답변을 읽으면 수신이 기록됩니다.
호스트가 세션 ID를 제공하지 않으면 두 명령에 같은 `--session ID`를 붙입니다.
지원되는 훅에서 다음 이벤트에 짧은 알림을 보낼 수 있습니다. 세션이
자동으로 깨어난다는 보장은 없습니다.

실패하거나 취소한 호출도 한도에서 차감합니다. `oms consult --disable-auto`는
새 자동 자문을 막고 백그라운드 호출의 취소를 요청합니다. 명시적으로 선택한
Plan 작업, 검토, 게시 절차에는 각각의 검사를 그대로 적용합니다.
한도와 복구 방법은 [네이티브 협업](docs/NATIVE-COLLABORATION.md)을 참고하세요.
자동 자문에는 선택적으로 `--intent diagnosis`를 붙여 같은 모델과 계정에 승인된 effort 중 하나를 선택할 수 있습니다. 측정 범위는 [오프라인 평가](docs/NATIVE-BENCHMARK.md)를 참고하세요.

실제 호출 없이 선택만 관찰하려면 다음처럼 제안 기록을 남깁니다. 같은 요청 ID로 다시 실행하면 기존 기록을 돌려줍니다.

```bash
oms consult --observe-auto --request-id trial-1 --to claude --reason conflicting-evidence
```

### A2A 오프라인 테스트

OMS는 [HelloWorld 예제의 요청·응답 기록](crates/oms-command-peer/tests/hello-world-v1.json)을 재생하고
오류 상황을 모의해 Agent2Agent(A2A) 1.0.1을 테스트합니다. **외부 A2A 에이전트에 직접 연결하는 기능은 아직 지원하지 않습니다.**

로컬 클라이언트는 `oms consult --a2a`에 A2A JSON-RPC 요청을 한 건씩 보낼 수 있습니다.
기존 체크아웃 승인 범위에서 비동기 텍스트 `SendMessage`, `GetTask`, `CancelTask`를 지원합니다.
성공한 결과를 읽으면 수신으로 기록됩니다. 일반 CLI와 MCP에서도 같은 요청을 조회할 수 있습니다.

OMS 저장소 루트에서 [지정된 Rust 버전](rust-toolchain.toml)으로 실행합니다.
의존성이 캐시에 없으면 온라인에서 `cargo fetch --locked`를 먼저 한 번 실행합니다.
공급자 계정, 체크아웃 승인, 실행 중인 서버는 필요 없습니다.

```bash
cargo test --locked --offline -p oms-command-peer --test a2a
cargo test --locked --offline -p oms-command-peer --test peer_contract \
  project_auto_consult_replays_one_read_only_native_call -- --exact
cargo test --locked --offline -p oms --test native_entry_contract \
  detached_peer_replays_only_to_requesting_session_and_cancels -- --exact
```

- **`a2a` (4 passed)** — Agent Card와 `SendMessage`, `GetTask`의 응답을 검증합니다. `CancelTask` 응답이 유실된 상황을 재현해 작업을 다시 제출하지 않고 원래 작업을 조회하는지도 확인합니다.
- **`peer_contract` (1 passed)** — OMS에 같은 요청 ID를 두 번 보내면 같은 인사말을 돌려줍니다. 이때 모의 CLI가 한 번만 실행되고 임시 승인 한도에서 한 번만 차감되는지 확인합니다.
- **`native_entry_contract`** — 가짜 제공자로 MCP에서 제출한 요청을 로컬 A2A에서 재조회하고 CLI 영수증, 세션 격리와 취소를 확인합니다.

HelloWorld에서 확인한 동작과 MCP Tasks, ACP, A2A의 지원 범위는 [프로토콜 검증 문서](docs/NATIVE-PROTOCOLS.md)에 정리했습니다.

## 저장소 구조

```text
.
├── Cargo.toml             # 전체 네이티브 Rust 크레이트 workspace 루트
├── crates/                # `oms` 바이너리 및 모듈형 컨트롤 플레인 크레이트
├── scripts/               # 얇은 Bash 진입점(`scripts/oms`) 및 검증 게이트
├── custom-skills/         # 공유 `oms-*` 스킬 및 provider 라우팅 레퍼런스
├── roles/                 # 기본 제공 역할 정의 (builder, reviewer, advisor 등)
├── templates/             # 프로젝트 계약 및 워크플로 템플릿
├── config/                # 패널·작업 기본 라우팅 정책
├── docs/                  # 아키텍처, CLI, 설치, 패널 가이드 문서
└── tests/                 # 포터빌리티 및 설치 라이프사이클 스모크 테스트
```

상세 가이드는 [문서 지도](docs/README.md), 기여 및 로컬 검증 규칙은 [CONTRIBUTING.md](CONTRIBUTING.md)에서 확인할 수 있습니다.

## 설계 원칙

- **로컬 실행과 작업 격리.** OMS는 로컬 파일과 네이티브 provider CLI를 연결합니다. 수정을 위임할 때는 worktree를 격리하고 경로를 지정합니다.
- **외부로 나가는 데이터 보호.** 스크러버는 외부 전송 텍스트의 비밀 패턴을 검사하고 지원되는 화면과 출력에서 로컬 경로를 마스킹합니다. [보안 경계](docs/COMPONENTS.md#security-boundary)
- **명확한 승인 권한.** 위임받은 세션은 변경과 근거를 반환합니다. 패치 수락과 게시에는 각각 권한이 필요합니다.

작업 흐름에 도움이 됐다면 [GitHub](https://github.com/eightmm/oh-my-setting)에 ⭐ 하나 남겨 주세요!
