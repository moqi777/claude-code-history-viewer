#!/bin/sh
# Stand-in for `claude -p`, `codex exec` and `agy` in the digest tests. Never
# calls an AI. It always reads its stdin to EOF first (like the real CLIs,
# which hang when the caller leaves stdin open), so an engine that forgets to
# close the pipe makes the test time out.
#
# Environment: FAKE_AI_DIR (required) holds the control and record files:
#   mode         what to do (default "ok"); mode-<n> overrides it for call n
#   count        number of calls so far
#   args-<n>     argv of call n, one per line
#   input-<n>    stdin of call n
#   cwd-<n>      working directory of call n
#   cleaned      conversation IDs passed to `conversations clean -y <id>`
# Modes: ok, nothing, quota, auth, bad_json, bad_range, leaky, fail, slow, update, print_timeout, no_init

case "$1" in
  --version) echo "fake-ai 9.9.9"; exit 0 ;;
  conversations)
    if [ "$2" = "clean" ]; then
      dir="${FAKE_AI_DIR:?FAKE_AI_DIR is not set}"
      for a in "$@"; do last="$a"; done
      printf '%s\n' "$last" >> "$dir/cleaned"
      exit 0
    fi
    ;;
esac

dir="${FAKE_AI_DIR:?FAKE_AI_DIR is not set}"
n=$(( $(cat "$dir/count" 2>/dev/null || echo 0) + 1 ))
echo "$n" > "$dir/count"
printf '%s\n' "$@" > "$dir/args-$n"
pwd > "$dir/cwd-$n"
cat > "$dir/input-$n"

mode=$(cat "$dir/mode-$n" 2>/dev/null || cat "$dir/mode" 2>/dev/null || echo ok)

codex=0
agy=0
out=""
agy_model=""
if [ "$1" = "exec" ]; then
  codex=1
  prev=""
  for a in "$@"; do
    if [ "$prev" = "-o" ]; then out="$a"; fi
    prev="$a"
  done
else
  prev=""
  for a in "$@"; do
    if [ "$prev" = "--agent" ] && [ "$a" = "agentkb-digest" ]; then agy=1; fi
    if [ "$prev" = "--output-format" ] && [ "$a" = "stream-json" ]; then agy=1; fi
    if [ "$prev" = "--model" ]; then agy_model="$a"; fi
    prev="$a"
  done
fi

agy_id=""
if [ "$agy" = 1 ]; then
  agy_id=$(cat "$dir/agy-id-$n" 2>/dev/null || cat "$dir/agy-id" 2>/dev/null || echo "fake-agy-conv-$n")
  if [ -f "$dir/agy-brain-root" ]; then
    brain_root=$(cat "$dir/agy-brain-root")
    mkdir -p "$brain_root/antigravity-cli/brain/$agy_id/.system_generated/logs"
    printf '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\\n<!-- agentkb-digest-internal -->\\nfake"}\n' \
      > "$brain_root/antigravity-cli/brain/$agy_id/.system_generated/logs/transcript_full.jsonl"
  fi
  if [ "$mode" != "no_init" ]; then
    if [ -n "$agy_model" ]; then
      printf '{"event":"init","conversation_id":"%s","init":{"model":"%s","agent":"agentkb-digest","permission_mode":"strict"}}\n' "$agy_id" "$agy_model"
    else
      printf '{"event":"init","conversation_id":"%s","init":{"agent":"agentkb-digest","permission_mode":"strict"}}\n' "$agy_id"
    fi
  fi
fi

from=$(sed -n 's/.*<messages from=#\([0-9][0-9]*\) to=#\([0-9][0-9]*\)>.*/\1/p' "$dir/input-$n" | head -1)
to=$(sed -n 's/.*<messages from=#\([0-9][0-9]*\) to=#\([0-9][0-9]*\)>.*/\2/p' "$dir/input-$n" | head -1)
from=${from:-1}
to=${to:-1}
prior=""
if grep -q '<previous_notes>' "$dir/input-$n"; then prior=" after earlier notes"; fi

entries() {
  printf '{"entries":[{"id":null,"title":"Fake note %s seq %s-%s","problem":"problem text","cause":"cause text","solution":"solution text","conclusion":"fake conclusion%s","keywords":["fake","note"],"seq_from":%s,"seq_to":%s}]}' \
    "$n" "$from" "$to" "$prior" "$from" "$to"
}

emit_claude() { # $1 = structured JSON or empty, $2 = result text
  usage='"usage":{"input_tokens":100,"cache_creation_input_tokens":10,"cache_read_input_tokens":5,"output_tokens":20},"modelUsage":{"fake-model":{}},"total_cost_usd":0.001'
  if [ -n "$1" ]; then
    printf '{"type":"result","subtype":"success","is_error":false,"num_turns":2,"structured_output":%s,%s}\n' "$1" "$usage"
  else
    printf '{"type":"result","subtype":"success","is_error":false,"num_turns":1,"result":"%s",%s}\n' "$2" "$usage"
  fi
}

emit_codex() { # $1 = final message
  [ -n "$out" ] && printf '%s' "$1" > "$out"
  echo '{"type":"thread.started","thread_id":"fake"}'
  echo '{"type":"turn.completed","usage":{"input_tokens":115,"cached_input_tokens":5,"output_tokens":20,"reasoning_output_tokens":0}}'
}

emit_agy() { # $1 = structured JSON or empty, $2 = response text
  usage='"usage":{"input_tokens":115,"output_tokens":20,"thinking_tokens":8,"cache_read_tokens":15,"total_tokens":135}'
  if [ -n "$1" ]; then
    printf '{"event":"result","result":{"conversation_id":"%s","status":"SUCCESS","num_turns":1,"duration_seconds":1.2,"structured_output":%s,%s}}\n' "$agy_id" "$1" "$usage"
  else
    printf '{"event":"result","result":{"conversation_id":"%s","status":"SUCCESS","num_turns":1,"duration_seconds":1.2,"response":"%s",%s}}\n' "$agy_id" "$2" "$usage"
  fi
}

emit() { # $1 = JSON text of the answer
  if [ "$codex" = 1 ]; then
    emit_codex "$1"
  elif [ "$agy" = 1 ]; then
    emit_agy "$1" ""
  else
    emit_claude "$1" ""
  fi
}

case "$mode" in
  ok|no_init) emit "$(entries)" ;;
  update) emit "$(entries)" ;;
  custom) emit "$(cat "$dir/answer.json")" ;;
  nothing) emit '{"entries":[]}' ;;
  bad_json)
    if [ "$codex" = 1 ]; then
      emit_codex "sorry, I cannot do that"
    elif [ "$agy" = 1 ]; then
      emit_agy "" "sorry, I cannot do that"
    else
      emit_claude "" "sorry, I cannot do that"
    fi ;;
  bad_range)
    emit '{"entries":[{"id":null,"title":"Out of range","problem":"p","cause":"","solution":"","conclusion":"c","keywords":["k"],"seq_from":900000,"seq_to":900001}]}' ;;
  leaky)
    emit "{\"entries\":[{\"id\":null,\"title\":\"Leaky\",\"problem\":\"p\",\"cause\":\"\",\"solution\":\"set password=hunter2hunter2 in the file\",\"conclusion\":\"c\",\"keywords\":[\"k\"],\"seq_from\":$from,\"seq_to\":$to}]}" ;;
  quota)
    if [ "$codex" = 1 ]; then
      echo '{"type":"error","message":"You'"'"'ve hit your usage limit. Upgrade to Pro or try again at 11:56 PM."}'
      echo '{"type":"turn.failed","error":{"message":"You'"'"'ve hit your usage limit. Upgrade to Pro or try again at 11:56 PM."}}'
    elif [ "$agy" = 1 ]; then
      printf '{"event":"result","result":{"conversation_id":"%s","status":"ERROR","error":"RESOURCE_EXHAUSTED: quota exceeded","finished_reason":"error"}}\n' "$agy_id"
      echo 'AGY_ERROR: {"short_error":"quota exceeded","status":"RESOURCE_EXHAUSTED","retryable":true}' >&2
    else
      echo '{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"You'"'"'ve hit your session limit · resets 8:20pm (Asia/Shanghai)","usage":{"input_tokens":0,"output_tokens":0}}'
    fi
    exit 1 ;;
  auth)
    if [ "$codex" = 1 ]; then
      echo '{"type":"turn.failed","error":{"message":"401 Unauthorized: please log in again"}}'
    elif [ "$agy" = 1 ]; then
      printf '{"event":"result","result":{"conversation_id":"%s","status":"ERROR","error":"authentication required","finished_reason":"error"}}\n' "$agy_id"
      echo 'AGY_ERROR: {"short_error":"authentication required","status":"UNAUTHENTICATED","retryable":false}' >&2
    else
      echo '{"type":"result","is_error":true,"api_error_status":401,"result":"Invalid API key · Please run /login","usage":{"input_tokens":0,"output_tokens":0}}'
    fi
    exit 1 ;;
  print_timeout)
    if [ "$agy" = 1 ]; then
      printf '{"event":"result","result":{"conversation_id":"%s","status":"ERROR","error":"print timeout exceeded","finished_reason":"print_timeout"}}\n' "$agy_id"
      echo 'AGY_ERROR: {"short_error":"print timeout exceeded","status":"DEADLINE_EXCEEDED","retryable":false,"reason":"print_timeout"}' >&2
      exit 3
    fi
    echo "boom" >&2; exit 1 ;;
  fail) echo "boom" >&2; exit 1 ;;
  slow) sleep 30; emit "$(entries)" ;;
  *) echo "unknown fake mode $mode" >&2; exit 3 ;;
esac
