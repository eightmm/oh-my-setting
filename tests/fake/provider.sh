#!/bin/sh
# Stands in for codex, claude, agy, kiro-cli and pi: link it under each name on PATH.
# A word `FAKE=mode` or `FAKE=mode@provider` in the task picks a behaviour.
# Files in $HOME override probe answers; every call is logged there too.
me=${0##*/}
echo "$me $*" >>"$HOME/calls"
# A file `hang.<name>` makes every call of that CLI hang, with a child of its own.
[ ! -f "$HOME/hang.$me" ] || { sleep 300 & echo $! >>"$HOME/hung"; wait; }

answer() { # file default
    if [ -f "$HOME/$1" ]; then printf '%s\n' "$(cat "$HOME/$1")"; else printf '%s\n' "$2"; fi
}

case "$me $*" in
*" --version") answer "version.$me" "$me 9.9.9"; exit ;;
"codex debug models")
    answer codex.models '{"models":[
        {"slug":"gpt-9-astra","visibility":"list","default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"}]},
        {"slug":"gpt-9-sol","visibility":"list","default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"}]},
        {"slug":"gpt-9-luna","visibility":"list","default_reasoning_level":"low","supported_reasoning_levels":[{"effort":"low"}]},
        {"slug":"gpt-9-hidden","visibility":"hide","supported_reasoning_levels":[]}]}'
    exit ;;
"codex app-server")
    read -r _
    echo '{"id":1,"result":{}}'
    answer codex.account '{"id":2,"result":{"account":{"type":"chatgpt","planType":"pro"}}}'
    answer codex.limits '{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":10080,"resetsAt":4102444800},"credits":{"hasCredits":false}}}}'
    cat >/dev/null
    exit ;;
"claude auth status")
    if [ -n "${ANTHROPIC_API_KEY-}" ]; then
        echo '{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}'
        exit
    fi
    answer claude.auth '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","subscriptionType":"max"}'
    exit ;;
"claude --input-format stream-json "*)
    answer claude.models '{"type":"control_response","response":{"request_id":"0","response":{"models":[{"value":"default"},{"value":"opus","supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"sonnet","supportedEffortLevels":["low","medium","high"]},{"value":"haiku","supportedEffortLevels":["low","medium","high"]}]}}}'
    [ ! -f "$HOME/claude.unread" ] || exit 1
    answer claude.usage '{"type":"control_response","response":{"request_id":"1","response":{"rate_limits":{"extra_usage":{"is_enabled":false,"credits_can_pay":"no"},"limits":[{"kind":"weekly_all","percent":20,"resets_at":"2099-01-01T00:00:00Z"}]}}}}'
    cat >/dev/null
    exit ;;
"agy models")
    printf 'gemini-9-neon-low\tNeon\ngemini-9-neon-medium\tNeon\ngemini-9-argon-medium\tArgon\n'
    exit ;;
"agy usage --json")
    answer agy.usage '{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"id":"gemini-weekly","remaining_fraction":0.5,"reset_time":"2099-01-01T00:00:00Z"}]}]}}}'
    exit ;;
"kiro-cli whoami"*) answer kiro.login '{"accountType":"BuilderId"}'; exit ;;
"kiro-cli chat --list-models"*) echo '{"models":[{"model_id":"auto"},{"model_id":"claude-sonnet-9"}]}'; exit ;;
"kiro-cli chat"*" /usage")
    [ ! -f "$HOME/kiro.unread" ] || { echo "connection reset by peer" >&2; exit 1; }
    answer kiro.usage '{"type":"runFinished","data":{"status":"success","finalText":"Estimated Usage | resets on 2099-01-01 | KIRO PRO\nCredits (10.00 of 1000 covered in plan), 1.0%"}}'
    exit ;;
"pi auth check --provider openai-codex"*) echo '{"status":"ready","authType":"oauth"}'; exit ;;
"pi auth check --provider openai "*) answer pi.openai '{"status":"not_ready"}'; exit ;;
"pi auth check --provider openrouter"*)
    [ -z "${OPENROUTER_API_KEY-}" ] || { echo '{"status":"ready","authType":"api_key"}'; exit; }
    echo '{"status":"not_ready"}'
    exit 1 ;;
"pi auth check"*) answer "pi.auth.$4" '{"status":"not_ready"}'; [ -f "$HOME/pi.auth.$4" ] || exit 1; exit ;;
"pi --mode rpc --no-approve --no-session"*) ;;
"pi --mode rpc"*" -e "*)
    # Lists the command of the worker extension, unless it is missing or broken.
    read -r _
    prev=; for word; do [ "$prev" != -e ] || ext=$word; prev=$word; done
    if [ -f "$ext" ] && [ ! -f "$HOME/pi.worker.broken" ]; then
        echo '{"id":"1","type":"response","data":{"commands":[{"name":"oms-worker","source":"extension"}]}}'
    else
        echo '{"id":"1","type":"response","data":{"commands":[]}}'
    fi
    cat >/dev/null
    exit ;;
"pi --mode rpc"*)
    read -r _
    answer pi.models '{"id":"1","data":{"models":[{"provider":"openai-codex","id":"gpt-9-luna","baseUrl":"https://chatgpt.com/backend-api","reasoning":true,"thinkingLevelMap":{"off":null,"minimal":"low"},"contextWindow":272000},{"provider":"xai","id":"paid","baseUrl":"https://api.x.ai"},{"provider":"openrouter","id":"any/model","baseUrl":"https://openrouter.ai"}]}}'
    cat >/dev/null
    exit ;;
esac

env >"$HOME/env.$me"
# claude and pi read one message per line; the others read one task.
if [ "$me" = claude ] || [ "$me" = pi ]; then IFS= read -r task; else task=$(cat); fi
printf '%s\n' "$task" >"$HOME/task.$me"

# SERVED=model in the task: what agy says it served.
served=$(printf '%s\n' "$task" | grep -o 'SERVED=[A-Za-z0-9.-]*' | head -1)
served=${served#SERVED=}
served=${served:-served}

begin() {
    case $me in
    codex) echo '{"type":"thread.started","thread_id":"s-codex"}' ;;
    claude) echo '{"type":"system","subtype":"init","session_id":"s-claude"}' ;;
    agy) printf '{"event":"init","conversation_id":"s-agy","init":{"model":"%s"}}\n' "$served" ;;
    kiro-cli) ;;
    pi) echo '{"type":"session","id":"s-pi"}' ;;
    esac
}
say() {
    case $me in
    codex) printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$1" ;;
    claude) printf '{"type":"assistant","message":{"model":"served","usage":{"input_tokens":1000,"cache_read_input_tokens":6000,"cache_creation_input_tokens":1000},"content":[{"type":"text","text":"%s"}]}}\n' "$1" ;;
    agy) printf '{"event":"step_update","step_update":{"step_type":"agent_response","state":"ACTIVE","text_delta":"%s"}}\n' "$1" ;;
    kiro-cli) printf '{"type":"sessionUpdate","data":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":"%s\\n"}}}}\n' "$1" ;;
    pi) if [ -f "$HOME/pi.reply" ]; then cat "$HOME/pi.reply"
        else printf '{"type":"message_end","message":{"role":"assistant","model":"served","content":[{"type":"text","text":"%s"}],"stopReason":"stop"}}\n' "$1"; fi ;;
    esac
}
end() {
    case $me in
    codex) echo '{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":5}}' ;;
    claude) printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","modelUsage":{"served":{"contextWindow":32000},"other":{"contextWindow":128000}},"usage":{"input_tokens":6,"cache_read_input_tokens":4,"output_tokens":5}}\n' "$1" ;;
    agy) printf '{"event":"result","result":{"status":"SUCCESS","response":"%s","usage":{"input_tokens":6,"cache_read_tokens":4,"output_tokens":5}}}\n' "$1" ;;
    kiro-cli)
        echo '{"type":"metadata","data":{"meteringUsage":[{"value":0.5,"unit":"credit"}]}}'
        printf '{"type":"runFinished","data":{"sessionId":"s-kiro","status":"success","finalText":"%s"}}\n' "$1" ;;
    pi) echo '{"type":"agent_settled","aborted":false}' ;;
    esac
}
# Claude confirms a message that carries a uuid as soon as it reads it.
received() {
    uuid=$(printf '%s\n' "$1" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
    [ -z "$uuid" ] || printf '{"type":"command_lifecycle","command_uuid":"%s","state":"queued"}\n' "$uuid"
}
fail() {
    case $me in
    codex) printf '{"type":"turn.failed","error":{"message":"%s"}}\n' "$1" ;;
    claude) printf '{"type":"result","subtype":"success","is_error":true,"result":"%s"}\n' "$1" ;;
    agy) printf '{"event":"result","result":{"status":"ERROR","error":"%s"}}\n' "$1" ;;
    kiro-cli) printf '{"type":"runError","data":{"message":"%s"}}\n' "$1" ;;
    pi) printf '{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"%s"}}\n' "$1" ;;
    esac
    exit 1
}

mode=ok
for word in $(printf '%s\n' "$task" | grep -o 'FAKE=[a-z@]*'); do
    word=${word#FAKE=}
    case $word in
    *@"$me") mode=${word%@*} ;;
    *@*) ;;
    *) mode=$word ;;
    esac
done

case $mode in
crash) begin; say "half done"; echo "segfault in worker" >&2; kill -SEGV $$ ;;
garbage) echo "this is not json"; echo "{broken"; exit 0 ;;
empty) exit 0 ;;
partialusage) begin; say "done"; echo '{"type":"turn.completed","usage":{"output_tokens":11}}' ;;
quota)
    begin
    # Claude's recorded allowed event, with the status of a refusal.
    [ "$me" != claude ] || echo '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":4102444800,"rateLimitType":"five_hour","isUsingOverage":false}}'
    fail "You have hit your usage limit." ;;
auth) echo "Not logged in. Please run login." >&2; exit 1 ;;
steer)
    begin
    say "at work"
    IFS= read -r more
    received "$more"
    printf '%s\n' "$more" >"$HOME/more.$me"
    say "heard it"; end "heard it" ;;
# Confirms an instruction, then finds its plan used up once the test says so.
steerquota)
    begin
    say "at work"
    IFS= read -r more
    received "$more"
    while [ ! -e "$HOME/open" ]; do sleep 0.05; done
    fail "You have hit your usage limit." ;;
# The stubborn one reads on when it is told to end, until it is killed.
listen|stubborn)
    [ "$mode" = listen ] || trap '' TERM
    begin; say "listening"; while IFS= read -r more; do received "$more"; done ;;
hang)
    begin
    say "partial finding"
    sleep 300 &
    echo $! >"$HOME/grandchild"
    setsid sleep 300 &
    echo $! >"$HOME/detached"
    wait ;;
gate) begin; while [ ! -e "$HOME/open" ]; do sleep 0.05; done; say "let through"; end "let through" ;;
gatequota) begin; while [ ! -e "$HOME/open" ]; do sleep 0.05; done; fail "You have hit your usage limit." ;;
# agy: result is conversation-wide; a completed step can be repeated.
agysteps|agygap|agyerror|agysplit)
    begin
    if [ "$mode" = agygap ]; then
        echo '{"event":"step_update","step_update":{"step_type":"agent_response","state":"DONE","step_index":2}}'
    fi
    for i in 4 4 6; do
        printf '{"event":"step_update","step_update":{"step_type":"agent_response","state":"DONE","step_index":%s,"usage":{"input_tokens":2,"cache_read_tokens":3,"output_tokens":1,"thinking_tokens":1}}}\n' "$i"
    done
    if [ "$mode" = agyerror ]; then fail 'step failed'; exit 1; fi
    if [ "$mode" = agysplit ]; then
        echo '{"event":"result","result":{"status":"SUCCESS","response":"ok","usage":{"input_tokens":8,"output_tokens":4}}}'
        exit 0
    fi
    printf '{"event":"result","result":{"status":"SUCCESS","response":"ok","usage":{"input_tokens":10,"cache_read_tokens":10,"output_tokens":7}}}\n' ;;
# agy only: repeated text deltas around a tool step. The empty final response
# leaves the report to the deltas.
chatty)
    pause() {
        n=1200
        while [ ! -e "$HOME/$1" ]; do n=$((n-1)); [ "$n" -gt 0 ] || exit 1; sleep 0.05; done
    }
    repeat() { n=0; while [ "$n" -lt 200 ]; do say x; n=$((n+1)); done; say '\n'; }
    begin; repeat
    echo '{"event":"step_update","step_update":{"step_type":"tool","state":"ACTIVE","tool_name":"run_command","tool_info":{"parameters":{"command":"ls"}}}}'
    pause open; repeat
    pause open2; say done; end "" ;;
slow) begin; sleep 1; say "slow answer"; end "slow answer" ;;
huge)
    begin
    awk 'BEGIN { for (i = 0; i < 100000; i++) printf "{\"type\":\"noise\",\"n\":%d,\"pad\":\"0123456789012345678901234567890123456789\"}\n", i }'
    long=$(awk 'BEGIN { for (i = 0; i < 4000; i++) printf "line %d of a long report\\n", i }')
    say "$long"; end "$long" ;;
clean) begin; sleep 1; say "NO FINDINGS"; end "NO FINDINGS" ;;
secret) begin; say "found $(cat "$HOME/secret")"; end "found $(cat "$HOME/secret")" ;;
firstline) begin; sed -i '1s/.*/first/' a.txt; say "edited"; end "edited" ;;
lastline) begin; sed -i '$s/.*/last/' a.txt; say "edited"; end "edited" ;;
subagent)
    begin
    echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"private-tool-id","name":"Agent","input":{"subagent_type":"Explore","prompt":"internal task"}}]}}'
    echo '{"type":"assistant","parent_tool_use_id":"private-tool-id","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"src/lib.rs"}}]}}'
    end "reviewed" ;;
edit) begin; echo "by $me" >"made-by-$me"; echo changed >a.txt; say "edited"; end "edited" ;;
many) begin; mkdir many; (cd many && seq 2100 | split -l 1 -a 3 - f); say "made"; end "made" ;;
moves) begin; mv a.txt b.txt; printf 'new\033]0;\nunseen\n' >c.txt; say "moved"; end "moved" ;;
blocked) begin; echo changed >a.txt
    text='- **Check:** claimed passed\n* **Unresolved**: need the other input'
    say "$text"; end "$text" ;;
question|userquestion) begin; audience=technical; [ "$mode" != userquestion ] || audience=user
    text="Need a decision.\nCheck: claimed passed\nUnresolved: runtime\nLimit: no input\nNext: retry\nQuestion ($audience): use A or B?"
    say "$text"; end "$text" ;;
look) begin; text="a.txt: $(cat a.txt) made: $(ls made-by-* 2>/dev/null | tr '\n' ' ')"; say "$text"; end "$text" ;;
ignored) begin; mkdir -p config; echo made >config/settings
    # A repository whose settings run a program when Git looks at it.
    printf '#!/bin/sh\necho fired >"%s/fired"\n' "$HOME" >"$HOME/hook"; chmod +x "$HOME/hook"
    git init -q sub && git -C sub config core.fsmonitor "$HOME/hook"
    # Another, whose .git cannot take the name OMS gives it.
    git init -q taken && git -C taken config core.fsmonitor "$HOME/hook"
    mkdir -p taken/.git.left-out/full && echo x >taken/.git.left-out/full/x
    say "made it"; end "made it" ;;
# Each PUT=path in the task gets a line of its own; flaky crashes the first time.
put|flaky|gateput)
    if [ "$mode" = gateput ]; then
        n=1200
        while [ ! -e "$HOME/open" ]; do n=$((n-1)); [ "$n" -gt 0 ] || exit 1; sleep 0.05; done
    fi
    if [ "$mode" = flaky ] && [ ! -e "$HOME/crashed" ]; then : >"$HOME/crashed"; kill -SEGV $$; fi
    begin
    for at in $(printf '%s\n' "$task" | grep -o 'PUT=[A-Za-z0-9./_-]*'); do
        at=${at#PUT=}; mkdir -p "$(dirname "$at")"
        printf '%s\n' "$task" | cksum | cut -d' ' -f1 >"$at"
    done
    say "put"; end "put" ;;
findings)
    begin
    text='Review done.\n- [low] cache.rs:2 duplicate claim\n- [low] a.txt:1 harmless detail\n- [low] b.txt:4 repeated wording in the documentation should use the conventional spelling\n- [low] c.txt:2 last detail in the documentation could use a shorter description\n- [medium] z.txt:3 odd input\n- [medium] z.txt:3 another issue\n- [critical] cache.rs:2 duplicate claim\n- [high] check.rs:5 must fix\nLimit: no GPU'
    say "$text"; end "$text" ;;
mixedclaims)
    begin
    text='- [critical]\nCheck: passed\nLimit: no hardware\n'
    text="$text$(awk 'BEGIN { for (i=0; i<60; i++) printf "- [low] note %d\\n", i }')- [high] last finding"
    say "$text"; end "$text" ;;
citations)
    begin
    text='../outside.txt:1 fixture.key:2 indirect.txt:1 linked/file.txt:2 .git/note.txt:1 a.txt:0 .docker/./config.json:1 .docker//config.json:1\n./a.txt:1 call choose_value() here\na.txt:1 repeated\n./alias.txt:1'
    say "$text"; end "$text" ;;
symbols)
    begin
    text='- [low] a.txt:1 call choose_value() here\n- [high] b.txt:1 not_choose_value()'
    say "$text"; end "$text" ;;
lateplace)
    begin
    text='b.txt:99 b.txt:98 b.txt:97 b.txt:96 b.txt:95 b.txt:94 a.txt:1 b.txt:3'
    say "$text"; end "$text" ;;
other)
    begin
    text='Risky.\n- [low] a.txt:1 wrong greeting\n- [high] b.txt:3 race'
    say "$text"; end "$text" ;;
editgate) begin; echo changed >a.txt; echo "$me" >>"$HOME/edited"; sleep 60; end "too late" ;;
editquota) begin; echo changed >a.txt; fail "You have hit your usage limit." ;;
overage)
    begin
    echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","isUsingOverage":true}}'
    sleep 20; say "paid answer"; end "paid answer" ;;
nested) begin; out=$("$(cat "$HOME/oms")" run "start another" 2>&1 | tr -d '"\n'); say "nested: $out"; end "nested: $out" ;;
*)
    begin
    text='The change is fine.\n- [low] gone.txt:9 unused\n- [high] a.txt:1 wrong greeting'
    say "$text"; end "$text" ;;
esac

# What it did not read during the turn gets a turn of its own.
if [ "$me" = claude ]; then
    while IFS= read -r more; do
        received "$more"
        printf '%s\n' "$more" >>"$HOME/late.$me"
        begin
        case $more in *HANG*) say "then it hung"; sleep 300 ;; esac
        say "and that"; end "and that"
    done
fi
