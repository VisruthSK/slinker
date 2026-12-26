import concurrent.futures, os, pathlib, subprocess, tempfile, time
nt = os.name == 'nt'
home = subprocess.run('R RHOME', shell=True, capture_output=True, text=True).stdout.strip()
r = home + ('/bin/x64/R.exe' if nt else '/bin/R')
direct = home + ('/bin/x64/Rterm.exe' if nt else '/bin/exec/R')
work = pathlib.Path(tempfile.mkdtemp())
def fixture(base):
    d = base / 'linkdep'; (d / 'R').mkdir(parents=True)
    (d / 'DESCRIPTION').write_text("Package: linkdep\nVersion: 1.0.0\nTitle: F\nDescription: F.\nAuthors@R: person('A','B',email='a@example.com',role=c('aut','cre'))\nLicense: MIT\nEncoding: UTF-8\nImports: tools\n")
    (d / 'NAMESPACE').write_text('export(run)\n'); (d / 'R/code.R').write_text('run <- function() 1\n')
    return d
dep = fixture(work)
n = 0
def lib(base=work):
    global n; n += 1; p = base / f'l{n}'; p.mkdir(); return p.as_posix()
def run(cmd, env=None, cwd=None):
    p = subprocess.run(cmd, capture_output=True, text=True, env={**os.environ, **(env or {})}, cwd=cwd)
    if p.returncode: print('FAILED', cmd, p.stderr[-400:])
    return p.stdout
def med(name, make, env=None, k=7):
    t = []
    for _ in range(k):
        c = make(); s = time.time(); run(c, env); t.append(time.time() - s)
    print(f'{name:52s} {sorted(t)[k//2]*1000:6.0f} ms', flush=True)
s = work / 'x.R'; s.write_text('1\n'); s = str(s)
unix = {} if nt else dict(line.split('=', 1) for line in run([r, 'CMD', 'env']).splitlines() if '=' in line and (line.startswith('R_') or line.startswith('LD_')or line.startswith('DYLD_')))
print('cpus', os.cpu_count())
med('process spawn (python -c 0)', lambda: ['git', '--version'])
med('R --vanilla', lambda: [r, '--vanilla', '--no-echo', '-f', s])
med('R binary directly', lambda: [direct, '--vanilla', '--no-echo', '-f', s], unix)
med('R binary directly, methods only', lambda: [direct, '--vanilla', '--no-echo', '-f', s], {**unix, 'R_DEFAULT_PACKAGES': 'methods'})
med('R binary directly, no packages', lambda: [direct, '--vanilla', '--no-echo', '-f', s], {**unix, 'R_DEFAULT_PACKAGES': 'NULL'})
med('R CMD INSTALL --no-test-load', lambda: [r, 'CMD', 'INSTALL', '--no-test-load', '--library=' + lib(), str(dep)])
if nt:
    d = pathlib.Path('D:/probe'); d.mkdir(exist_ok=True); other = fixture(d)
    med('R CMD INSTALL on D: with TEMP on D:', lambda: [r, 'CMD', 'INSTALL', '--no-test-load', '--library=' + lib(d), str(other)], {'TEMP': 'D:/probe', 'TMP': 'D:/probe', 'TMPDIR': 'D:/probe'})
elif os.path.isdir('/dev/shm'):
    d = pathlib.Path('/dev/shm/probe'); d.mkdir(); other = fixture(d)
    med('R CMD INSTALL in /dev/shm', lambda: [r, 'CMD', 'INSTALL', '--no-test-load', '--library=' + lib(d), str(other)], {'TMPDIR': '/dev/shm/probe'})
t = work / 't.R'
t.write_text(r'''
t0 <- proc.time()[[3]]
el <- function(l) { t1 <- proc.time()[[3]]; cat(sprintf("%-52s %6.0f ms\n", l, 1000 * (t1 - t0))); t0 <<- proc.time()[[3]] }
a <- commandArgs(TRUE)
inst <- function(k) invisible(capture.output(suppressMessages(tools:::.install_packages(c("--no-test-load", paste0("--library=", a[[k + 1]]), a[[1]]), no.q = TRUE))))
inst(1); el("in-process install, first"); inst(2); el("in-process install, second"); inst(3); el("in-process install, third")
original <- tools:::R_runR
ns <- asNamespace("tools")
calls <- list()
body(ns$.install_packages)
unlockBinding("R_runR", ns)
assign("R_runR", function(cmd = NULL, Ropts = "", env = "", ...) {
  start <- proc.time()[[3]]
  value <- original(cmd, Ropts, env, ...)
  cat(sprintf("  child R %.0f ms: %s | %s | %s\n", 1000 * (proc.time()[[3]] - start), paste(cmd, collapse = "; "), Ropts, paste(env, collapse = " ")), file = stderr())
  value
}, ns)
inst(4); el("in-process install, traced")
if (.Platform$OS.type == "unix") {
  loadNamespace("compiler"); loadNamespace("parallel")
  t0 <- proc.time()[[3]]
  for (i in 1:10) parallel::mccollect(parallel::mcparallel(1L))
  el("10 forks")
}
''')
p = subprocess.run([r, '--vanilla', '--no-echo', '-f', str(t), '--args', dep.as_posix(), lib(), lib(), lib(), lib()], capture_output=True, text=True)
print(p.stdout[-1500:]); print(p.stderr[-2500:])
for k in (1, 2, 3, 4, 6, 8):
    libs = [lib() for _ in range(4 * k)]
    b = time.time()
    with concurrent.futures.ThreadPoolExecutor(k) as pool:
        list(pool.map(lambda l: run([r, 'CMD', 'INSTALL', '--no-test-load', '--library=' + l, str(dep)]), libs))
    e = time.time() - b
    print(f'{k} at once: {len(libs)/e:5.2f} installs per second', flush=True)
