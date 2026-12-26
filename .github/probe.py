import os, shutil, subprocess, sys, tempfile, time, pathlib
work = pathlib.Path(tempfile.mkdtemp())
exe = '.exe' if os.name == 'nt' else ''
slinker = str(pathlib.Path('target/debug/slinker' + exe).resolve())
if os.name == 'nt':
    home = subprocess.run('R RHOME', shell=True, capture_output=True, text=True).stdout.strip()
    r = home + '/bin/x64/R.exe'
    if not os.path.exists(r): r = home + '/bin/R.exe'
else:
    home = subprocess.run(['R', 'RHOME'], capture_output=True, text=True).stdout.strip()
    r = home + '/bin/R'
def package(root, name, imports, ns, code):
    (root / 'R').mkdir(parents=True)
    (root / 'DESCRIPTION').write_text(f"Package: {name}\nVersion: 1.0.0\nTitle: Fixture\nDescription: Fixture.\nAuthors@R: person('A', 'B', email='a@example.com', role=c('aut','cre'))\nLicense: MIT\nEncoding: UTF-8\nImports: {imports}\n")
    (root / 'NAMESPACE').write_text(ns)
    (root / 'R/code.R').write_text(code)
dep, root = work / 'linkdep', work / 'linkroot'
package(dep, 'linkdep', 'tools', 'export(run)\n', 'state <- new.env()\nrun <- function() 1\n')
package(root, 'linkroot', 'linkdep', 'importFrom(linkdep, run)\nexport(use)\n', 'use <- function() run()\n')
script = work / 'x.R'; script.write_text('1\n')
count = 0
def fresh():
    global count
    count += 1
    p = work / f'lib{count}'; p.mkdir(); return str(p)
def timed(name, make, n=5, env=None):
    times = []
    for _ in range(n):
        cmd = make(); t = time.time()
        p = subprocess.run(cmd, capture_output=True, text=True, env={**os.environ, **(env or {})})
        times.append(time.time() - t)
    print(f'{name:46s} {sorted(times)[n//2]*1000:7.0f} ms  exit {p.returncode}', flush=True)
    if p.returncode: print(p.stderr[-600:])
install = lambda *f, pk=dep: (lambda: [r, 'CMD', 'INSTALL', *f, '--library=' + fresh(), str(pk)])
print('cpus', os.cpu_count())
timed('R --vanilla', lambda: [r, '--vanilla', '--no-echo', '-f', str(script)])
timed('R --vanilla, no default packages', lambda: [r, '--vanilla', '--no-echo', '-f', str(script)], env={'R_DEFAULT_PACKAGES': 'NULL'})
timed('R CMD INSTALL --no-test-load', install('--no-test-load'))
timed('  + --no-byte-compile', install('--no-test-load', '--no-byte-compile'))
timed('  + --no-docs --no-help', install('--no-test-load', '--no-docs', '--no-help'))
timed('  + --no-staged-install', install('--no-test-load', '--no-staged-install'))
timed('  + all three', install('--no-test-load', '--no-docs', '--no-help', '--no-byte-compile', '--no-staged-install'))
timed('  4 packages in one call', lambda: [r, 'CMD', 'INSTALL', '--no-test-load', '--library=' + fresh(), str(dep), str(dep), str(dep), str(dep)], n=3)
library = fresh()
subprocess.run([r, 'CMD', 'INSTALL', '--no-test-load', '--library=' + library, str(dep)], capture_output=True)
outs = [0]
def build():
    outs[0] += 1
    return [slinker, 'build', '--lib', library, '--output', str(work / f'out{outs[0]}'), str(root)]
timed('slinker build, cold cache', build, n=1, env={'SLINKER_CACHE_DIR': str(work / 'cache')})
timed('slinker build, warm cache', build, env={'SLINKER_CACHE_DIR': str(work / 'cache')})
timed('install generated', install('--no-test-load', pk=work / 'out1'))
timed('R session on the original', lambda: [r, '--vanilla', '--no-echo', '-e', 'loadNamespace("linkdep")'], env={'R_LIBS': library})
os.makedirs('probe-out', exist_ok=True)
