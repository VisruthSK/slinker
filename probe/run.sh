cargo build --release -q --package slinker-cli --all-features 2>/dev/null
B=$PWD/probe-out; mkdir -p $B/lib; W=$PWD; n=0
while IFS= read -r h; do [ -z "$h" ] && continue; n=$((n+1)); p=hook$n
 IFS='@' read -r code hook <<< "$h"; [ -z "$hook" ] && { hook=$code; code=; }
 mkdir -p $B/$p/R $B/r$n/R
 printf 'Package: %s\nVersion: 1.0.0\nTitle: T\nDescription: D.\nLicense: MIT\nAuthor: A\nMaintainer: A <a@b.c>\n' $p > $B/$p/DESCRIPTION
 printf 'export(run)\nS3method(as.list, noisy)\n' > $B/$p/NAMESPACE
 printf '%b\n' "as.list.noisy <- function(x, ...) { cat('ran'); unclass(x) }\nstate <- new.env()\nloud <- function() cat('loud')\n$code" > $B/$p/R/a.R
 printf '.onLoad <- function(libname, pkgname) {\n %s\n invisible() }\nrun <- function() 1L\n' "$hook" >> $B/$p/R/a.R
 printf 'Package: r%s\nVersion: 1.0.0\nTitle: T\nDescription: D.\nLicense: MIT\nAuthor: A\nMaintainer: A <a@b.c>\nImports: %s\n' $n $p > $B/r$n/DESCRIPTION
 printf 'importFrom(%s, run)\nexport(use)\n' $p > $B/r$n/NAMESPACE; echo 'use <- function() run()' > $B/r$n/R/a.R
done < probe/hooks.txt
R CMD INSTALL --no-help --no-test-load --library=$B/lib $B/hook* > $B/install.txt 2>&1 || tail -3 $B/install.txt
n=0
while IFS= read -r h; do [ -z "$h" ] && continue; n=$((n+1)); s=$(date +%s%N)
 rm -f /tmp/dbg; out=$(SLINKER_PROF=/tmp/prof.hook SLINKER_DBG=/tmp/dbg timeout ${T:-25} $W/target/release/slinker build --lib $B/lib --output $B/o$n $B/r$n 2>&1); c=$?
 echo "[$c $(( ($(date +%s%N)-s)/1000000 ))ms] $h"; [ $c = 0 ] || echo "$out" | grep '^    - ' | sort -u | head -6 | cut -c1-420
 [ $c = 124 ] && python3 probe/prof.py /tmp/prof.hook | sed '/^samples/,$d' | grep -v '^   lib' | head -120; rm -f /tmp/prof.hook*
 grep "^WHY" /tmp/dbg 2>/dev/null | head -12 | cut -c1-900; grep -v "^FRAME" /tmp/dbg > /tmp/d2 2>/dev/null; mv /tmp/d2 /tmp/dbg; [ -s /tmp/dbg ] && { head -14 /tmp/dbg | cut -c1-400; grep '^pass' /tmp/dbg | tail -2 | cut -c1-1500; tail -12 /tmp/dbg; }
done < probe/hooks.txt
for p in $(cat probe/packages.txt); do s=$(date +%s); rm -f /tmp/dbg
 SLINKER_PROF=/tmp/prof.bin SLINKER_DBG=/tmp/dbg timeout ${TB:-150} target/release/slinker-dev blockers $p > /tmp/o.txt 2>&1; echo "== $p $? $(( $(date +%s)-s ))s"; head -${LINES_OUT:-40} /tmp/o.txt | cut -c1-200
 grep "^RESTART" /tmp/dbg | cut -c1-600; grep "^MANY" /tmp/dbg | tail -1;  grep "^COLLIDE" /tmp/dbg | head -3 | cut -c1-900; grep "^FIRST" /tmp/dbg | head -60 | cut -c1-560; grep -v "^FIRST" /tmp/dbg > /tmp/d4; mv /tmp/d4 /tmp/dbg
 grep "^LOOP" /tmp/dbg | tail -4 | cut -c1-9000; grep -v '^LOOP' /tmp/dbg > /tmp/d3; mv /tmp/d3 /tmp/dbg
 grep "^WHY" /tmp/dbg 2>/dev/null | tail -14 | cut -c1-900;  [ -f /tmp/dbg ] && { grep '^pass' /tmp/dbg | awk 'NR%3==1' | cut -c1-1400 | tail -4; tail -13 /tmp/dbg | cut -c1-600; }
 python3 probe/prof.py /tmp/prof.bin
 [ -n "$LOAD" ] && timeout 60 target/release/slinker-dev load $p 2>&1 | cut -c1-330 | head -${LOAD_OUT:-60}
done
true
