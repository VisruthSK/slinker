S="SCRATCH"
cd $S/expwt && cargo build --release -p slinker-cli --message-format short 2>&1 | grep -E "error|Finished"
[ "${PIPESTATUS[0]}" = 0 ] || exit 1
cp target/release/slinker.exe $S/slinker-exp.exe
rm -rf $S/expcache $S/exp-out
python $S/run_exp.py ,held+apply
python $S/parity.py $S/slinker-exp.exe
