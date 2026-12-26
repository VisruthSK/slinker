set -u
mkdir -p probe-out
echo -1 | sudo tee /proc/sys/kernel/perf_event_paranoid > /dev/null
echo 0 | sudo tee /proc/sys/kernel/kptr_restrict > /dev/null
sudo bpftrace -B none -e 'tracepoint:sched:sched_process_exit { @cpu[comm, pid == tid] = sum(curtask->se.sum_exec_runtime / 1000000); @n[comm, pid == tid] = count(); }' > probe-out/threads.txt 2>&1 &
sleep 8
sudo perf record -q -a -F 149 -e cpu-clock -g --call-graph fp -o /tmp/perf.data -- sudo -u "$USER" env "PATH=$PATH" "HOME=$HOME" "R_LIBS_USER=$R_LIBS_USER" NOT_CRAN=true cargo nextest run --locked --workspace --tests --all-features --no-fail-fast -E 'test(known_callees::) or test(build_materializer::) or test(load_hooks::)' 2>&1 | grep Summary
sudo pkill -INT bpftrace; sleep 2
sudo perf report -i /tmp/perf.data --no-children -g none --percent-limit 0.5 --sort comm --stdio 2>/dev/null > probe-out/comm.txt
sudo perf report -i /tmp/perf.data --no-children -g none --percent-limit 0.3 --sort comm,dso,symbol --stdio 2>/dev/null > probe-out/symbols.txt
sudo perf report -i /tmp/perf.data --no-children -g none --percent-limit 0.3 --sort comm,dso --stdio 2>/dev/null > probe-out/dso.txt
export SLINKER_PROFILE=1
python3 .github/profile.py > probe-out/profile.txt 2>&1
