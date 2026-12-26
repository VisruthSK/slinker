import json, os, pathlib, shutil, subprocess, sys, tarfile, tempfile, urllib.request
nt = os.name == 'nt'
here = pathlib.Path('.github').resolve()
exe = '.exe' if nt else ''
slinker = str(pathlib.Path('target/release/slinker' + exe).resolve())
home = subprocess.run('R RHOME', shell=True, capture_output=True, text=True).stdout.strip()
r = home + ('/bin/x64/R.exe' if nt else '/bin/R')
work = pathlib.Path(tempfile.mkdtemp()).resolve()
base = {**os.environ, 'OPENBLAS_NUM_THREADS': '1'}
lib = subprocess.run([r, '--vanilla', '--no-echo', '-e', 'cat(.libPaths(), sep="\n")'], capture_output=True, text=True, env=base).stdout.split('\n')
lib = [l for l in lib if l]
print('libraries', lib)
def package(root, name, imports, ns, code):
    (root / 'R').mkdir(parents=True)
    (root / 'DESCRIPTION').write_text(f"Package: {name}\nVersion: 1.0.0\nTitle: Fixture\nDescription: Fixture.\nAuthors@R: person('A', 'B', email='a@example.com', role=c('aut','cre'))\nLicense: MIT\nEncoding: UTF-8\nImports: {imports}\n")
    (root / 'NAMESPACE').write_text(ns); (root / 'R/code.R').write_text(code)
dep, root = work / 'linkdep', work / 'linkroot'
package(dep, 'linkdep', 'tools', 'export(run)\n', 'state <- new.env()\nrun <- function() 1\n')
package(root, 'linkroot', 'linkdep', 'importFrom(linkdep, run)\nexport(use)\n', 'use <- function() run()\n')
small = work / 'small'; small.mkdir()
subprocess.run([r, 'CMD', 'INSTALL', '--no-test-load', f'--library={small}', str(dep)], capture_output=True, env=base)
def source(name):
    out = subprocess.run([r, '--vanilla', '--no-echo', '-e', f'cat(download.packages("{name}", "{work.as_posix()}", repos="https://cloud.r-project.org", type="source")[1,2])'], capture_output=True, text=True, env=base).stdout.strip().split('\n')[-1]
    tarfile.open(out).extractall(work / 'src'); return work / 'src' / name
roots = {'trivial': (root, [str(small)]), 'RFormatter': (source('RFormatter'), lib), 'knitr': (source('knitr'), lib)}
libs = lambda l: (';' if nt else ':').join(l)
results = {}
def bench(name, command, prepare=None, env=None, cwd=None, runs=8):
    out = work / 'h.json'
    cmd = ['hyperfine', '-N', '-i', '--runs', str(runs), '--warmup', '1', '--style', 'none', '--export-json', str(out)]
    if prepare: cmd += ['--prepare', prepare]
    q = lambda a: '"' + str(a).replace('\\', '/') + '"'
    p = subprocess.run(cmd + [' '.join(q(a) for a in command)], env={**base, **(env or {})}, cwd=cwd, capture_output=True, text=True)
    if p.returncode or not out.exists() or not out.stat().st_size: out.unlink(missing_ok=True); print(name, 'FAILED', p.stdout[-300:], p.stderr[-500:]); return
    d = json.loads(out.read_text())['results'][0]; out.unlink()
    m = d['measurements']; w = [x['time_wall_clock']['value'] for x in m]; mean = sum(w) / len(w)
    print(f"{name:58s} {mean*1000:7.0f} ms  best {min(w)*1000:6.0f}  exits {sorted({x['exit_code'] for x in m})}", flush=True)
clean = here / 'clean.py'
clean.write_text("""import shutil, sys, os
for p in sys.argv[1:]:
    os.makedirs(p, exist_ok=True)
    for q in os.listdir(p):
        q = os.path.join(p, q)
        shutil.rmtree(q) if os.path.isdir(q) else os.remove(q)
""")
py = sys.executable.replace('\\', '/')
fresh = lambda *d: f'"{py}" "{clean.as_posix()}" ' + ' '.join(f'"{pathlib.Path(p).as_posix()}"' for p in d)
one = work / 'one.R'; one.write_text('1\n')
start = [r, '--no-save', '--no-restore', '--no-echo', '-f', one]
bench('R start, default packages', start, env={'R_PROFILE_USER': 'none'})
bench('R start, no packages', start, env={'R_DEFAULT_PACKAGES': 'NULL', 'R_PROFILE_USER': 'none'})
two = work / 'two.R'; two.write_text('invisible(loadNamespace("tools")); invisible(loadNamespace("utils"))\n')
bench('R start, no packages, then tools and utils', [*start[:-1], two], env={'R_DEFAULT_PACKAGES': 'NULL', 'R_PROFILE_USER': 'none'})
def tree(p):
    return {f.relative_to(p).as_posix(): f.read_bytes() for f in sorted(p.rglob('*')) if f.is_file()}
for name, (src, l) in roots.items():
    print('==', name)
    a, b, c, wd = (work / f'{name}-{x}' for x in ('src', 'lib', 'lib2', 'wd'))
    for d in (a, b, c, wd): d.mkdir()
    e = {'R_LIBS': libs(l), 'R_DEFAULT_PACKAGES': '', 'LC_COLLATE': 'C', 'R_PROFILE_USER': 'none'}
    n = 8 if name == 'trivial' else 4
    bench('  R CMD build step today', [r, 'CMD', 'R', '--no-restore', '--no-echo', '-f', here / 'freeze.R', '--args', src, a], fresh(a, wd), e, wd, n)
    frozen = next(a.iterdir()); shutil.copy(src / 'DESCRIPTION', frozen / 'DESCRIPTION')
    bench('  R CMD INSTALL step today', [r, 'CMD', 'INSTALL', '--no-test-load', f'--library={b.as_posix()}', frozen], None, e, wd, n)
    bench('  same, --no-help --no-demo --no-inst', [r, 'CMD', 'INSTALL', '--no-test-load', '--no-help', '--no-demo', '--no-inst', f'--library={c.as_posix()}', frozen], None, e, wd, n)
    merged = {**e, 'R_DEFAULT_PACKAGES': 'NULL'}
    s2 = work / f'{name}-src2'; s2.mkdir()
    bench('  both in one R process, no index step', [r, 'CMD', 'R', '--no-restore', '--no-echo', '-f', here / 'merged.R', '--args', src, s2, c], fresh(s2, c, wd), merged, wd, n)
    if not any(c.iterdir()):
        for d in (s2, wd): shutil.rmtree(d); d.mkdir()
        p = subprocess.run([r, 'CMD', 'R', '--no-restore', '--no-echo', '-f', str(here / 'merged.R'), '--args', str(src), str(s2), str(c)], env={**base, **merged}, cwd=wd, capture_output=True, text=True); print(p.stdout[-800:], p.stderr[-1500:])
        continue
    p1 = work / f'{name}-same'
    def install(kind):
        shutil.rmtree(p1, ignore_errors=True); p1.mkdir()
        if kind == 'today': cmd, v = [r, 'CMD', 'INSTALL', '--no-test-load', f'--library={p1.as_posix()}', frozen], e
        else:
            for d in (s2, wd): subprocess.run([sys.executable, str(clean), str(d)])
            cmd, v = [r, 'CMD', 'R', '--no-restore', '--no-echo', '-f', here / 'merged.R', '--args', src, s2, p1], merged
        subprocess.run([str(z) for z in cmd], env={**base, **v}, cwd=wd, capture_output=True); return tree(next(p1.iterdir()))
    x, again, y = install('today'), install('today'), install('merged')
    print('  only in the full install:', sorted({k.split('/')[0] + '/' + (k.split('/')[1] if k.startswith('Meta') else '*') for k in x.keys() - y.keys()}), ' only in the merged one:', sorted(y.keys() - x.keys())[:5])
    print('  two installs of today differ:', [k for k in x.keys() & again.keys() if x[k] != again[k]])
    print('  today and merged differ:', [k for k in x.keys() & y.keys() if x[k] != y[k]])
    fx, fy = tree(frozen), tree(next(s2.iterdir()))
    print('  frozen sources differ:', [k for k in fx.keys() | fy.keys() if fx.get(k) != fy.get(k)])
    given = [z for q in l for z in ('--lib', q)]
    cache = work / f'{name}-cache'; out = work / f'{name}-out'
    for command in ('build', 'check'):
        args = [slinker, command, *given, *(['--output', out] if command == 'build' else []), src]
        bench(f'  slinker {command}, cold cache', args, fresh(cache), {'SLINKER_CACHE_DIR': str(cache)}, None, max(3, n // 2))
        bench(f'  slinker {command}, warm cache', args, None, {'SLINKER_CACHE_DIR': str(cache)}, None, n)
    p = subprocess.run([str(z) for z in [slinker, 'build', *given, '--output', out, src]], env={**base, 'SLINKER_CACHE_DIR': str(cache), 'SLINKER_PROFILE': '1'}, capture_output=True, text=True)
    t = p.stderr
    print('\n'.join('   ' + q for q in t.split('\n') if any(w in q for w in ('(wall', 'analysis ', 'finalize ', 'r_worker', 'package_fing', ' ms'))))
