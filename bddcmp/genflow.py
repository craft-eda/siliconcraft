import tomllib,json,sys,os
ib=os.environ['SC_IBEX']; wt=sys.argv[1]
m=tomllib.load(open(wt+'/bench/frontend/ibex.toml','rb'))
d=[x for x in m['design'] if x['id']=='ibex-small'][0]
r=m['rtl']
def fix(p): return wt+'/bench/frontend/'+p[6:] if p.startswith('BENCH/') else ib+'/'+p
def tbl(p): return '{ '+', '.join(f'{k} = {json.dumps(v)}' for k,v in p.items())+' }'
read={"sources":[fix(p) for p in d['sources']],"headers":[fix(p) for p in r['headers']],"include_dirs":[fix(p) for p in r['include_dirs']],"defines":r['defines'],"compilation_unit":"single","roots":["IBEX="+ib,"BENCH="+wt+"/bench/frontend"]}
el={"top":r['top'],"parameters":[f"{k}={v}" for k,v in r['parameters'].items()]}
def step(n,c,p): return f'[[step]]\npath = "{n}"\ncommand = "{c}"\nparams = {tbl(p)}\n\n'
open('/build/cg1992/ibex.toml','w').write(step('read','read',read)+step('elaborate','elaborate',el)+step('word','io.write_word',{"out":"/build/cg1992/ibex.sw"}))
