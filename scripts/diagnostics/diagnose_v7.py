"""Bounded static caller attribution; not a semantic Rust call graph."""
import collections, pathlib, re, subprocess, tempfile, sys, hashlib
import diagnose_v6 as v6

CALL = re.compile(r'\b([A-Za-z_]\w*)\s*(?:::\s*<[^;{}\n]*>)?\s*\(')
ENTRY = re.compile(r'^(main|run_.*(?:worker|subscription|service)|spawn_.*worker|.*router.*)$')
REPEAT = re.compile(r'\bloop\s*\{|\bwhile\b|\binterval\s*\(|\bfor\s+\w+\s+in\b')
MAX_FILES=500
MAX_BYTES=24_000_000

def index(root,crate):
    base=root/'src/rust'/crate/'src'; defs=collections.defaultdict(list); refs=collections.defaultdict(list); count=0; size=0; skipped=0
    for p in sorted(base.rglob('*.rs')):
        if not p.resolve().is_relative_to(root.resolve()) or any(x in p.parts for x in ('target','vendor')):continue
        n=p.stat().st_size
        if count>=MAX_FILES or size+n>MAX_BYTES or n>v6.MAX_FILE:skipped+=1;continue
        count+=1;size+=n; rel=str(p.relative_to(root)); lines=p.read_text(errors='replace').splitlines()
        starts=[(i,m.group(1)) for i,l in enumerate(lines) if (m:=v6.FN.match(l))]
        for j,(i,name) in enumerate(starts):
            end=starts[j+1][0] if j+1<len(starts) else len(lines)
            # Stop at unindented closing brace of a top-level function when visible.
            indent=len(lines[i])-len(lines[i].lstrip()); close=' '*indent+'}'
            for k in range(i+1,end):
                if lines[k].rstrip()==close: end=k+1;break
            attrs=' '.join(lines[max(0,i-4):i]); test=bool(re.search(r'#\[(?:tokio::)?test\b|#\[cfg\(test\)\]',attrs)) or name.startswith('test_') or '/tests/' in rel or p.stem.endswith('_tests')
            node={'file':rel,'line':i+1,'function':name,'test':test,'entry_hint':bool(ENTRY.match(name)),'repeat_hint':any(REPEAT.search(l) for l in lines[i:end])}
            defs[name].append(node)
            for k in range(i+1,end):
                l=lines[k].split('//',1)[0]
                for m in CALL.finditer(l):
                    target=m.group(1)
                    if target!=name:refs[target].append({**node,'call_line':k+1})
    return defs,refs,{'files':count,'bytes':size,'skipped_files':skipped,'scope':str(base.relative_to(root))}

def warnings(path):
    if not path:return set()
    # Explicit compiler log only; old logs are not proof of current reachability.
    p=pathlib.Path(path)
    if not p.is_file() or p.stat().st_size>10_000_000:return set()
    s=p.read_text(errors='replace')
    out=set()
    for m in re.finditer(r'warning: (?:function|method) `([^`]+)` is never used\s*\n\s*--> ([^\n]+):([0-9]+):[0-9]+',s):
        f=m[2]; marker='src/rust/'
        if marker in f:out.add((f[f.index(marker):],m[1],int(m[3])))
    return out

def chains(c,defs,refs,depth=4):
    name=c['function']; paths=[]; tests=[]; q=collections.deque([(name,[],{name})]); seen=0
    while q and seen<80:
        target,path,visited=q.popleft();seen+=1
        for r in refs.get(target,[])[:80]:
            if r['test']:
                if len(tests)<8 and r not in tests:tests.append(r)
                continue
            if r['function'] in visited:continue
            edge={**r,'callee':target,'ambiguous_target':len(defs.get(target,[]))!=1}
            new=path+[edge]
            if len(paths)<40:paths.append(new)
            if len(new)<depth:q.append((r['function'],new,visited|{r['function']}))
    paths.sort(key=lambda p:(not any(r['entry_hint'] for r in p),any(r['ambiguous_target'] for r in p),-len(p)))
    return paths[:5],tests

def test_report(root,c):
    tool=root/'scripts/agent/efficiency/symbol_report.py'
    if not tool.is_file():return {'status':'UNAVAILABLE'}
    try:
        with tempfile.TemporaryFile() as f:
            p=subprocess.run([sys.executable,str(tool),c['function'],'--crate',c['file'].split('/')[2],'--limit','5','--chars','4000','--min-score','60'],cwd=root,stdout=f,stderr=subprocess.STDOUT,timeout=12);f.seek(0);b=f.read(5001)
        return {'status':'LEXICAL_TEST_DISCOVERY' if p.returncode==0 else 'UNAVAILABLE','output':b[:5000].decode(errors='replace'),'truncated':len(b)>5000}
    except (OSError,subprocess.TimeoutExpired) as e:return {'status':'UNAVAILABLE','reason':str(e)[:200]}

def investigate(report,root,navigation=True,compiler_log=None):
    root=pathlib.Path(root);out=v6.investigate(report,root,False);out['method']='V7 bounded lexical caller chains; entry hints are not runtime reachability proof. Shared worker paths are hypotheses. Working-tree hashes are not deployed-image proof.';out['index_coverage']={};cache={};warn=warnings(compiler_log);out['compiler_log']=str(compiler_log) if compiler_log else None
    for group,g in out['groups'].items():
        # Reconsider all candidates in original bounded source files before ranking.
        cs=[]
        for rel in v6.FILES[group]:cs.extend(v6.scan_file(root,rel,group)[0])
        for c in cs:
            crate=c['file'].split('/')[2]
            if crate not in cache:cache[crate]=index(root,crate);out['index_coverage'][crate]=cache[crate][2]
            defs,refs,_=cache[crate]; paths,tests=chains(c,defs,refs);c['caller_chains']=paths;c['test_references']=tests
            c['compiler_unused_warning']=(c['file'],c['function'],c['line']) in warn
            c['entry_hint_chain']=any(any(r['entry_hint'] for r in p) for p in paths)
            c['repeat_hint_chain']=any(any(r['repeat_hint'] for r in p) for p in paths)
            c['rank_score']=c['score']+3*int(bool(paths))+3*int(c['entry_hint_chain'])+2*int(c['repeat_hint_chain'])-20*int(c['compiler_unused_warning'])
            if not paths:c['rank_score']-=4
        cs.sort(key=lambda c:(-c['rank_score'],c['file'],c['line']));g['candidates']=cs[:8];g['candidate_count']=len(cs);g['unused_warning_matches']=[{'file':c['file'],'line':c['line'],'function':c['function']} for c in cs if c['compiler_unused_warning']]
        if navigation and cs:g['candidates'][0]['test_discovery']=test_report(root,cs[0])
        if group=='scouts':
            workers=sorted({r.get('observed','').split(': ',1)[0] for r in report.get('results',[]) if r.get('code')=='SCOUT_READ_AMPLIFICATION' and r.get('status')=='WARN'})
            common=collections.defaultdict(set)
            for c in cs[:20]:
                for p in c['caller_chains']:
                    for r in p:
                        if not r['ambiguous_target']:common[(r['file'],r['line'],r['function'])].add(c['function'])
            g['shared_dependency_hypotheses']=[{'file':k[0],'line':k[1],'function':k[2],'candidate_callees':sorted(v)} for k,v in sorted(common.items(),key=lambda kv:(-len(kv[1]),kv[0])) if len(v)>1][:8]
            g['affected_workers']=workers
    return out

def brief(data):
    lines=['# Source investigation V7',data['method']]
    for group,g in data['groups'].items():
        lines.append('\n'+group+' | '+', '.join(g['trigger_codes']))
        for c in g['candidates'][:3]:
            lines.append(f"{c['file']}:{c['line']} {c['function']} rank={c['rank_score']} lexical={c['score']}")
            if c['compiler_unused_warning']:lines.append('  Compiler log unused warning matches exact location; verify build configuration.')
            if c['caller_chains']:
                p=c['caller_chains'][0];lines.append('  Possible callers: '+ ' <- '.join(f"{r['function']}:{r['call_line']}" for r in p)+(' [ambiguous name]' if any(r['ambiguous_target'] for r in p) else ''))
            else:lines.append('  No lexical caller found in indexed scope; not proof of dead code.')
            for s in c['signals'][:2]:
                e=s['examples'][0];lines.append(f"  L{e['line']} {s['pattern']}: {e['text'][:110]}")
            if c['test_references']:lines.append('  Test references: '+', '.join(t['function'] for t in c['test_references'][:3]))
        if g.get('unused_warning_matches'):lines.append('  Demoted unused-warning candidates: '+', '.join(x['function'] for x in g['unused_warning_matches'][:5]))
        if group=='scouts':
            lines.append(f"  Affected workers: {len(g.get('affected_workers',[]))}; shared code candidates are not per-worker measured paths.")
            for h in g.get('shared_dependency_hypotheses',[])[:3]:lines.append(f"  Shared caller hypothesis: {h['function']}:{h['line']} -> {', '.join(h['candidate_callees'][:4])}")
        if g.get('missing_files'):lines.append(f"  Missing source files: {len(g['missing_files'])}")
    lines.append('\nIndex coverage, full caller chains and automatic test discovery output: source-investigation.json. Verify deployed revision and runtime attribution before changing code.')
    return '\n'.join(lines)+'\n'
