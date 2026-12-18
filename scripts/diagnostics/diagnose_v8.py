#!/usr/bin/env python3
"""Read-only V8 evidence enrichment; no ptrace, live SQL execution or model calls."""
import argparse, collections, concurrent.futures, datetime, json, math, pathlib, re, shutil, subprocess, tempfile, time, zipfile
import diagnose_v5 as v5
import diagnose_v7 as v7

ROOT=pathlib.Path(__file__).resolve().parents[2]
DOWNLOADS=pathlib.Path('/mnt/c/Users/ronni/Downloads')
MAX=20_000_000

def read_json(p):
    p=pathlib.Path(p)
    if p.stat().st_size>MAX: raise ValueError('oversize evidence')
    return json.loads(p.read_bytes())

def archive_source(p):
    p=pathlib.Path(p)
    if p.is_dir(): return read_json(p/'source-investigation.json')
    with zipfile.ZipFile(p) as z:
        i=z.getinfo('source-investigation.json')
        if i.file_size>MAX: raise ValueError('oversize source report')
        return json.loads(z.read(i))

def classify(c):
    # Keep ambiguous chains in the original report, never use them as evidence here.
    paths=[p for p in c.get('caller_chains',[]) if not any(e.get('ambiguous_target',True) for e in p)]
    names=[c['function']]+[e['function'] for p in paths for e in p]
    n=c['function']; recurring=any(re.search(r'run_.*(?:subscription|worker)|spawn_.*worker|poll_|refresh_',x) for x in names)
    startup=bool(re.match(r'load_.*state|rebuild_.*index|router|open$|main$',n))
    if c.get('compiler_unused_warning'): kind='UNUSED_WARNING'
    elif startup and not re.search('audit|quality',n):kind='STARTUP_OR_SETUP_CANDIDATE'
    elif recurring:kind='RECURRING_CANDIDATE'
    elif any(re.search('quality|handler|respond|snapshot|route',x) for x in names):kind='REQUEST_OR_ROUTE_CANDIDATE'
    else:kind='UNKNOWN'
    return kind,paths

def sql_plans(data):
    out=[]
    for q in data.get('queries',[]):
        plan=q.get('plan',{}); variants=q.get('variants')
        if not isinstance(variants,list):variants=[q]
        for v in variants:
            p=v.get('plan',plan); error=p.get('error') if isinstance(p,dict) else None
            if not isinstance(p,dict) or p.get('exit')!=0 or error:continue
            detail=p.get('output','')
            if not detail:continue
            out.append({'function':q.get('function'),'line':q.get('line'),'plan':str(detail)[:1200],'sql':str(q.get('sql',''))[:1000]})
    return out

def attribution(data):
    out=[]
    for r in data:
        targets=r.get('read_targets',{}); total=r.get('observations',{}).get('READ',0)
        valid=r.get('valid') is True and r.get('identity_before')==r.get('identity_after') and bool(r.get('identity_before'))
        out.append({'container':r.get('container'),'valid':valid,'sampled_reads':total,'targets':[{'file':k,'observations':v,'share_of_read_observations':round(v/total,4) if valid and total else None} for k,v in sorted(targets.items(),key=lambda kv:-kv[1])[:8]],'identity':r.get('identity_before'),'limitation':'Historical sampled syscall observations; not total I/O or function attribution.'})
    return out

# Optional explicit normalized instrumentation contract. No guesses about Rust fields.
def counter_delta(a,b):
    if not a.get('identity') or a.get('identity')!=b.get('identity'):return {'status':'UNKNOWN','reason':'identity changed or missing'}
    elapsed=b.get('monotonic_seconds',0)-a.get('monotonic_seconds',0)
    if elapsed<=0:return {'status':'UNKNOWN','reason':'invalid elapsed time'}
    fields={}
    for k in ('enqueued','coalesced','acknowledged','dropped','committed_unique','query_count','query_duration_ms','query_rows','query_payload_bytes','query_failed','query_cancelled'):
        x,y=a.get('counters',{}).get(k),b.get('counters',{}).get(k)
        if v5.num(x) and v5.num(y) and 0<=x<=y:fields[k]={'delta':y-x,'per_second':round((y-x)/elapsed,3)}
    return {'status':'OBSERVED' if fields else 'UNKNOWN','seconds':elapsed,'counters':fields,'active_queries':b.get('active_queries'),'peak_queries':b.get('peak_queries'),'ack_latency_ms':b.get('ack_latency_ms')}

def enrich(source,plans,attrib):
    for group,g in source.get('groups',{}).items():
        for c in g['candidates']:
            kind,paths=classify(c);c['lifecycle_hint']=kind;c['unambiguous_lexical_chains']=paths
            c['v8_rank']=c.get('rank_score',c.get('score',0))+(4 if kind=='RECURRING_CANDIDATE' else -8 if kind=='STARTUP_OR_SETUP_CANDIDATE' else -25 if kind=='UNUSED_WARNING' else 0)-(5 if not paths else 0)
            c['historical_sql_plans']=[p for p in plans if p['function']==c['function'] and c['file'].endswith('signal_store_audit.rs')][:4]
            c['runtime_function_confirmed']=False
        g['candidates'].sort(key=lambda c:-c['v8_rank'])
    source['runtime_attribution']=attrib;source['sql_plan_note']='Imported historical EXPLAIN evidence only; function name match does not verify current SQL or image.'
    return source

# /proc reads only. One shell per sample; use thread starttime to prevent TID reuse comparisons.
SNAP=r'''for t in /proc/1/task/[0-9]*; do
 [ -r "$t/stat" ] || continue
 printf 'THREAD %s\n' "${t##*/}"
 cat "$t/stat" 2>/dev/null
 cat "$t/io" 2>/dev/null
 done'''

def run(args,timeout=15):
    p=subprocess.run(args,capture_output=True,text=True,timeout=timeout);return p.returncode,p.stdout,p.stderr

def parse_threads(s):
    out={}
    for block in re.split(r'^THREAD ',s,flags=re.M)[1:]:
        ls=block.splitlines()
        if len(ls)<2:continue
        try:
            tid=int(ls[0]); rest=ls[1].rsplit(')',1)[1].split(); row={'starttime':int(rest[19]),'cpu_ticks':int(rest[11])+int(rest[12])}
            for l in ls[2:]:
                k,sep,v=l.partition(':')
                if sep and k in ('syscr','syscw','rchar','wchar','read_bytes','write_bytes'):row[k]=int(v)
            out[str(tid)]=row
        except (ValueError,IndexError):continue
    return out

def thread_delta(a,b,seconds):
    rows=[]
    if seconds<=0:return rows
    for tid in a.keys()&b.keys():
        x,y=a[tid],b[tid]
        if x['starttime']!=y['starttime']:continue
        r={'tid':tid}
        for k in ('cpu_ticks','syscr','syscw','rchar','read_bytes','write_bytes'):
            if k in x and k in y and y[k]>=x[k]:r[k+'_per_second']=round((y[k]-x[k])/seconds,2)
        rows.append(r)
    return sorted(rows,key=lambda r:-r.get('syscr_per_second',-1))

def profile(name,seconds):
    try:
        def ident():
            rc,s,e=run(['docker','inspect','--format','{{.Id}} {{.State.StartedAt}} {{.RestartCount}} {{.Image}}',name]);return s.strip() if not rc else None
        def sample():
            rc,s,e=run(['docker','exec',name,'sh','-c',SNAP]);return parse_threads(s) if not rc else {}
        i=ident();a=sample();t=time.monotonic();time.sleep(seconds);b=sample();elapsed=time.monotonic()-t;j=ident()
        stable=bool(i and i==j and a and b);rows=thread_delta(a,b,elapsed) if stable else []
        return {'container':name,'identity_before':i,'identity_after':j,'status':'OBSERVED' if rows else 'UNKNOWN','seconds':elapsed,'threads_before':len(a),'threads_after':len(b),'threads_matched':len(rows),'threads':rows,'limitation':'Only surviving threads measured; no sampled call stacks or file attribution.'}
    except (OSError,subprocess.TimeoutExpired) as e:return {'container':name,'status':'UNKNOWN','reason':str(e)[:200]}

def brief(d):
    lines=['# V8 diagnostic evidence','Lifecycle and caller classifications are lexical hypotheses, not measured execution.']
    for group,g in d.get('groups',{}).items():
        lines.append('\n'+group)
        for c in g['candidates'][:4]:
            lines.append(f"{c['file']}:{c['line']} {c['function']} | {c['lifecycle_hint']} | rank {c['v8_rank']}")
            if c['unambiguous_lexical_chains']:lines.append('  Lexical callers: '+' <- '.join(e['function'] for e in c['unambiguous_lexical_chains'][0]))
            if c['historical_sql_plans']:lines.append('  Historical SQL plan attached; verify against deployed revision.')
            if c.get('test_references'):lines.append('  Tests: '+', '.join(t['function'] for t in c['test_references'][:3]))
    for r in d.get('runtime_attribution',[]):
        lines.append(f"\nHistorical file attribution: {r['container']} valid={r['valid']} sampled reads={r['sampled_reads']}")
        for t in r['targets'][:3]:lines.append('  '+str(t))
    for r in d.get('profiles',[]):
        lines.append(f"\nThread profile {r['container']}: {r['status']}")
        for t in r.get('threads',[])[:3]:lines.append('  '+json.dumps(t,separators=(',',':')))
    if 'instrumentation' in d:lines.append('\nInstrumentation: '+json.dumps(d['instrumentation'])[:1500])
    lines.append('\nNo function-level runtime attribution established. Full evidence: evidence.json.')
    return '\n'.join(lines)+'\n'

import diagnose_runtime_profile

def main():
    p=argparse.ArgumentParser();p.add_argument('mode',choices=['source','profile']);p.add_argument('--current');p.add_argument('--reuse-source',action='store_true');p.add_argument('--sql',type=pathlib.Path);p.add_argument('--attribution',type=pathlib.Path);p.add_argument('--compiler-log');p.add_argument('--metrics-before',type=pathlib.Path);p.add_argument('--metrics-after',type=pathlib.Path);p.add_argument('--container',action='append',default=[]);p.add_argument('--seconds',type=int,default=15);p.add_argument('--runtime',action='store_true');p.add_argument('--out',type=pathlib.Path,default=DOWNLOADS);a=p.parse_args()
    if not 5<=a.seconds<=60 or len(a.container)>3:p.error('5–60 seconds, max 3 containers')
    if a.mode=='source' and not a.current:p.error('--current required')
    if a.mode=='profile' and not a.container:p.error('--container required')
    if bool(a.metrics_before)!=bool(a.metrics_after):p.error('supply both metrics snapshots')
    d={}
    if a.current:
        print('[SOURCE] reusing historical candidates' if a.reuse_source else '[SOURCE] refreshing current working-tree candidates',flush=True)
        r=v5.load_report(a.current);d=archive_source(a.current) if a.reuse_source else v7.investigate(r,ROOT,False,a.compiler_log)
    enrich(d,sql_plans(read_json(a.sql)) if a.sql else [],attribution(read_json(a.attribution)) if a.attribution else [])
    if a.metrics_before:d['instrumentation']=counter_delta(read_json(a.metrics_before),read_json(a.metrics_after))
    if a.mode=='profile':
        if a.runtime:
            print('[PROFILE] bounded runtime profiling',flush=True)
            d['runtime_profiles'] = []
            runtime_dir = pathlib.Path(tempfile.mkdtemp(prefix='sbe-runtime-profile-'))
            for name in a.container:
                target = runtime_dir / re.sub(r'[^a-zA-Z0-9_.-]', '_', name)
                d['runtime_profiles'].append(
                    diagnose_runtime_profile.collect(name, a.seconds, target)
                )
        else:
            print('[PROFILE] bounded thread samples',flush=True)
            with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
                d['profiles']=list(pool.map(lambda n:profile(n,a.seconds),a.container))
    a.out.mkdir(parents=True,exist_ok=True);out=pathlib.Path(tempfile.mkdtemp(prefix=datetime.datetime.now().strftime('sbe-diagnose-v8-%Y%m%d-%H%M%S-'),dir=a.out));d['timestamp']=datetime.datetime.now(datetime.timezone.utc).isoformat();(out/'evidence.json').write_text(json.dumps(d,indent=2));(out/'source-brief.txt').write_text(brief(d));print(brief(d));print('Archive:',shutil.make_archive(str(out),'zip',out))
    if a.mode=='profile' and a.runtime:
        for item in d['runtime_profiles']:
            print('[RUNTIME]', item['container'], item['status'],
                  'perf=' + item.get('perf_status','not attempted'), flush=True)
        for source in runtime_dir.rglob('*'):
            if source.is_file():
                target = out / 'runtime' / source.relative_to(runtime_dir)
                target.parent.mkdir(parents=True,exist_ok=True)
                shutil.copy2(source,target)
        (out/'evidence.json').write_text(json.dumps(d,indent=2))
        shutil.make_archive(str(out),'zip',out)
        shutil.rmtree(runtime_dir)
    return 0
if __name__=='__main__':raise SystemExit(main())
