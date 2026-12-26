set -u
sudo bpftrace -B none -e '
tracepoint:syscalls:sys_enter_execve { printf("E %llu %d %d ", nsecs, pid, curtask->real_parent->tgid); join(args->argv); }
tracepoint:sched:sched_process_fork { printf("F %llu %d %d\n", nsecs, args->child_pid, args->parent_pid); }
tracepoint:sched:sched_process_exit /pid == tid/ { printf("X %llu %d %llu\n", nsecs, pid, curtask->se.sum_exec_runtime); }' > /tmp/trace.txt 2> /tmp/trace.err &
sleep 8
run() { echo "== $1"; date +%s%N; cargo nextest run --locked --workspace --tests --all-features --no-fail-fast "${@:2}" 2>&1 | grep -E 'PASS|FAIL|Summary'; }
mkdir -p probe-out
vmstat 5 > probe-out/vmstat.txt &
echo "B $(awk '{printf "%d", $1*1e9}' /proc/uptime)" > probe-out/marks.txt
run full > probe-out/nextest.txt
echo "E $(awk '{printf "%d", $1*1e9}' /proc/uptime)" >> probe-out/marks.txt
sudo pkill -INT bpftrace; sleep 2
cat /tmp/trace.err | head; wc -l /tmp/trace.txt
gzip -c /tmp/trace.txt > probe-out/trace.txt.gz
tail -1 probe-out/nextest.txt
