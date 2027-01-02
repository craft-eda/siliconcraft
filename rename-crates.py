# Renames the crates of a checkout in the current folder (flat crates/<name>), formats the changed Rust files and stages all.
import re,subprocess,os,sys
craft='api core alloc-probe text format testdata lit bdd db mmap word aiger bit irtext kernel pass sim worker slang ghdl downto astli frontend sat prove logic wave verilog liberty lef cmd-base cli tclcore tcl'.split()
M={'sc-'+n:'craft-'+n for n in craft}
M.update({'sc-blast':'craft-blast','sc-bv':'craft-bv','sc-lrat':'craft-lrat','sc-word-lean':'craft-lean','sc-craft-adapter':'craft-ui-adapter','sc-equiv':'fc-equiv','sc-equiv-rtl':'fc-rtl','sc-equiv-net':'fc-netlist','sc-equiv-cert':'fc-cert','sc-equiv-search':'fc-search','sc-equiv-model':'craft-model','sc-equiv-aig':'craft-model-aig','sc-equiv-word':'craft-word-model'})
U={k.replace('-','_'):v.replace('-','_') for k,v in M.items()}; A={**M,**U}
rx=re.compile(r'(?<![A-Za-z0-9_-])('+'|'.join(sorted(map(re.escape,A),key=len,reverse=True))+r')(?![A-Za-z0-9_-])')
fs=subprocess.check_output(['git','ls-files','-z']).decode().split('\0')[:-1]
n=0
for f in fs:
    if f.startswith(('nix/aeneas.nix','nix/lean-aeneas.nix')) or (f.startswith('crates/sc-') and ('/lean/' in f and f.endswith('.lean') or f.endswith('/src/proved.rs') or f.endswith('/lean-toolchain')) and f.split('/')[1] in ('sc-lrat','sc-blast')): continue
    if os.path.islink(f) or not os.path.isfile(f) or f.startswith(('workers/',)): continue
    b=open(f,'rb').read()
    if b'\0' in b[:8000]: continue
    try: t=b.decode()
    except UnicodeDecodeError: continue
    u=rx.sub(lambda m:A[m[1]],t)
    if u!=t: open(f,'w',newline='').write(u); n+=1
for k,v in M.items():
    for e in ('md','mdx'):
        d='docs/site/src/content/docs/crates/'
        if os.path.isfile(d+k+'.'+e): os.rename(d+k+'.'+e,d+v+'.'+e)
    if os.path.isdir('crates/'+k): os.rename('crates/'+k,'crates/'+v)
rs=[f for f in subprocess.check_output(['git','ls-files','-mco','--exclude-standard','*.rs']).decode().split('\n') if f and os.path.isfile(f) and not f.startswith(('workers/',))]
for i in range(0,len(rs),200): subprocess.run([os.environ.get('RUSTFMT','rustfmt'),'--edition','2024']+rs[i:i+200],stderr=subprocess.DEVNULL)
subprocess.check_call(['git','add','-A']); print('files changed',n)
