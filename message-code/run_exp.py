import subprocess,os,json,time,csv,io,sys
from concurrent.futures import ThreadPoolExecutor
S=os.path.dirname(os.path.abspath(__file__))
exe=os.path.join(S,'slinker-exp.exe')
def root(pkg,fn):
    d=os.path.join(S,'roots',pkg,'devroot'); os.makedirs(d+'/R',exist_ok=True)
    open(d+'/DESCRIPTION','w').write(f'Package: devroot\nVersion: 0.0.1\nTitle: T\nDescription: D.\nLicense: MIT\nImports: {pkg}\n')
    open(d+'/NAMESPACE','w').write(f'importFrom({pkg}, {fn})\nexport(use)\n')
    open(d+'/R/use.R','w').write(f'use <- function(...) {fn}(...)\n')
    return d
def over(pid):
    out=subprocess.run(['tasklist','/FI',f'PID eq {pid}','/FO','CSV','/NH'],capture_output=True,text=True).stdout
    try: return int(''.join(c for c in next(csv.reader(io.StringIO(out)))[4] if c.isdigit()))>4*1024*1024
    except Exception: return False
def run(job):
    (pkg,fn),exp=job
    base=os.path.join(S,'exp-out',f'{pkg}-{exp or "base"}'); os.makedirs(os.path.dirname(base),exist_ok=True)
    env=dict(os.environ,EXP=exp,SLINKER_CACHE_DIR=os.path.join(S,'expcache',pkg+'-'+(exp or 'base')))
    libs=[S+'/forklib','SCRATCH','C:/Program Files/R/R-4.6.2/library']
    args=[exe,'check','--json']+[x for l in libs for x in('--lib',l)]+[root(pkg,fn)]
    t=time.time(); why=''
    with open(base+'.json','w') as o,open(base+'.err','w') as e:
        p=subprocess.Popen(args,stdout=o,stderr=e,env=env)
        while p.poll() is None:
            time.sleep(1)
            if time.time()-t>120 or over(p.pid): why=' KILLED'; p.kill(); break
        p.wait()
    try:
        d=json.load(open(base+'.json',encoding='utf-8')); b={(x['code'],x.get('package'),x.get('binding'),str(x.get('location')),x['message']) for g in d.get('groups',[]) for x in g['blockers']}
    except Exception as ex: return f'{pkg} {exp}: {ex}{why}'
    json.dump(sorted(map(list,b),key=str),open(base+'.set','w'))
    return f'{pkg} {exp or "base"}: {len(b)} blockers, {sum("inside `{}`" in x[4] for x in b)} glue, {time.time()-t:.0f}s{why}'
t=[('cli','rule'),('httr2','request')]
jobs=[(x,e) for x in t for e in sys.argv[1].split(',')]
with ThreadPoolExecutor(3) as ex:
    for r in ex.map(run,jobs): print(r,flush=True)
