import re
source = open('.github/probe.py').read().split("print('cpus'")[0]
exec(source)
library = fresh()
subprocess.run([r, 'CMD', 'INSTALL', '--no-test-load', '--library=' + library, str(dep)], capture_output=True)
for i in range(3):
    t = time.time()
    p = subprocess.run([slinker, 'build', '--lib', library, '--output', str(work / f'out{i}'), str(root)], capture_output=True, text=True, env={**os.environ, 'SLINKER_CACHE_DIR': str(work / 'cache')})
    print('== build', i, time.time() - t); print(p.stdout[-6000:]); print(p.stderr[-9000:])
