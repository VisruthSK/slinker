import struct,subprocess,bisect,collections,re,sys
import glob,os
fs=sorted((x for x in glob.glob(sys.argv[1]+'.*') if not x.endswith('.maps')),key=os.path.getsize); print([(x,os.path.getsize(x)) for x in fs]); f=fs[-1]; base=None
l=open(f+'.maps').readline().split(); base=int(l[0].split('-')[0],16); exe=l[-1]
print(exe)
syms=[]
for l in subprocess.run(['nm','-C','--defined-only',exe],capture_output=True,text=True).stdout.splitlines():
    p=l.split(' ',2)
    if len(p)==3 and p[1] in 'tTwW': syms.append((int(p[0],16),p[2]))
syms.sort(); ad=[a for a,_ in syms]
def name(a):
    if a<base: return 'lib'
    a-=base
    if a>ad[-1]+100000: return 'lib'
    return re.sub(r'::h[0-9a-f]{16}$','',syms[bisect.bisect_right(ad,a)-1][1])
leaf=collections.Counter(); inc=collections.Counter(); own=collections.Counter(); n=0
d=open(f,'rb').read()
for i in range(0,len(d)-511,512):
    s=[name(a) for a in struct.unpack('64Q',d[i:i+512]) if a]
    s=[x for x in s if 'dbg_tick' not in x]
    while s and s[0]=='lib': s.pop(0)
    if not s: continue
    n+=1; leaf[s[0]]+=1
    own[next((x for x in s if 'load_trace' in x and 'closure' not in x),'?')]+=1
    for x in set(s): inc[x]+=1

for g in fs:
    l=open(g+'.maps').readline().split(); base=int(l[0].split('-')[0],16)
    if l[-1]!=exe or 'hook' not in g: continue
    d=open(g,'rb').read(); m=struct.pack('64Q',*[1]*64); i=d.find(m)
    if i<0: continue
    j=d.find(m,i+512); k=0
    for a in range(i+512,j,512):
        st=[name(x) for x in struct.unpack('64Q',d[a:a+512]) if x]
        st=[x[:400].replace('slinker_core::','')[:130] for x in st if 'dbg' not in x]
        print('THREAD',g,k); k+=1
        print('   '+'\n   '.join(st[:34]))
print('samples',n)
for t,c,k in (('LEAF',leaf,25),('OWN',own,25),('INC',inc,45)):
    print(t)
    for a,b in c.most_common(k): print(' ',b,a[:400].replace('slinker_core::analysis::load_trace::','').replace('<slinker_core::package::store::PackageStore>','')[:110])

for x in glob.glob(sys.argv[1]+'*'): os.remove(x)
