import subprocess,os,json,sys
from concurrent.futures import ThreadPoolExecutor
S=os.path.dirname(os.path.abspath(__file__)); W=S+'/parity'; os.makedirs(W,exist_ok=True)
exe=sys.argv[1]
def pkg(d,name,imports,ns,code):
    os.makedirs(d+'/R',exist_ok=True)
    open(d+'/DESCRIPTION','w').write(f"Package: {name}\nVersion: 1.0.0\nTitle: T\nDescription: D.\nLicense: MIT\nEncoding: UTF-8\nImports: {imports}\n")
    open(d+'/NAMESPACE','w').write(ns); open(d+'/R/code.R','w').write(code)
LINK="""run <- function(message, .envir = parent.frame()) {
  declare(slinker(message = evaluated_as_glue_in(.envir)))
  fill(message, .envir)
}
fill <- function(text, envir) {
  declare(slinker(code = evaluated_in(envir)))
  code <- gsub('^[^{]*[{]|[}][^}]*$', '', text)
  paste0(sub('[{].*$', '', text), eval(parse(text = code), envir))
}
helper <- function(x) paste('helped', x)
size <- function(x) UseMethod('size')
size.thing <- function(x) helper('thing')
size.default <- function(x) 'plain'
format.thing <- function(x, ...) helper('format')
"""
if not os.path.exists(W+'/lib/linkdep'):
    pkg(W+'/linkdep','linkdep','tools','export(run, helper, size)\nS3method(size, thing)\nS3method(size, default)\nS3method(format, thing)\n',LINK)
    os.makedirs(W+'/lib',exist_ok=True)
    subprocess.run(['R','CMD','INSTALL','--no-docs','-l',W+'/lib',W+'/linkdep'],check=True,capture_output=True,shell=True)
codes=[l for l in open(S+'/codes.txt').read().split('\n') if l]
PRE="double <- function(y) y * 2; "
REST="\napply_to <- function(f, x) f(x)\nown <- function(x) paste('own', x)\nfirst <- function(a, b) a\n"
def one(a):
    i,code,kind=a
    d=f'{W}/r{i}{kind}'
    if code.startswith('BODY '): body=code[5:] if kind=='t' else None
    elif kind=='t': body=PRE+"run("+json.dumps('value: {'+code+'}')+")"
    else: body=PRE+"paste0('value: ', { "+code+" })"
    if body is None: return ''
    pkg(d,'linkroot','linkdep','export(use)\nimportFrom(linkdep, run, helper, size)\n','use <- function(x) { '+body+' }'+REST)
    r=subprocess.run([exe,'check','--json','--lib',W+'/lib',d],capture_output=True,text=True,encoding='utf-8',env=dict(os.environ,SLINKER_CACHE_DIR=W+'/cache'),timeout=100)
    try: j=json.loads(r.stdout)
    except Exception: return 'ERR '+(r.stderr or r.stdout)[-300:]
    if j['status']=='ok': return 'ok'
    return 'X '+' | '.join(sorted({b['message'][:110] for g in j.get('groups',[]) for b in g['blockers']}))[:260]
jobs=[(i,c,k) for i,c in enumerate(codes) for k in 'tc']
with ThreadPoolExecutor(6) as ex: res=list(ex.map(one,jobs))
for n,c in enumerate(codes):
    t,o=res[2*n],res[2*n+1]
    print(('   ' if t[:1]==o[:1] or not o else '!! ')+c); print('      text:',t); 
    if o: print('      code:',o)
