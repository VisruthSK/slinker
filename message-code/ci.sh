U=https://github.com/VisruthSK/slinker/pull/172
read_checks() { gh pr checks $U --json name,bucket --jq 'group_by(.bucket)|map("\(.[0].bucket) \(length)")|join(", ")'; }
failed() { gh pr checks $U --json bucket --jq '[.[]|select(.bucket=="fail")]|length'; }
pending() { gh pr checks $U --json bucket --jq '[.[]|select(.bucket=="pending")]|length'; }
while true; do
  gh event listen --resource $U --event com.github.pull_request.check_suite.status.changed.v1 --timeout 90m >/dev/null 2>&1 &
  L=$!; sleep 5
  P=$(pending)
  if [ "$P" = 0 ] && [ "$(gh pr checks $U --json name --jq length)" -gt 2 ]; then kill $L; break; fi
  wait $L
done
read_checks; gh pr checks $U --json name,bucket,link --jq '.[]|select(.bucket=="fail")|"\(.name) \(.link)"'
