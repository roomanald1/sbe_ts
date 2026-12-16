#!/usr/bin/env python3
"""Scout database evidence: bounded, read-only EXPLAIN; never execute extracted queries."""
import argparse, concurrent.futures, datetime, hashlib, json, pathlib, re, shutil, subprocess, tempfile, zipfile
import diagnose_v8 as v8
import diagnose_v7 as v7
ROOT=pathlib.Path(__file__).resolve().parents[2]
FILES=('src/rust/strategy/src/scout_worker.rs','src/rust/strategy/src/scouts/service.rs','src/rust/strategy/src/worker_metrics.rs')
# Rust ordinary and raw string literals; lexical, not macro expansion.
LITERAL=re.compile(r'r(\#*)"(.*?)"\1|"((?:\\.|[^"\\])*)"',re.S)
FN=re.compile(r'^\s*(?:(?:pub(?:\([^)]*\))?|async|unsafe|const)\s+)*fn\s+(\w+)',re.M)
DB=re.compile(r'^/data/workers/[A-Za-z0-9_.-]+\.sqlite$')
NAME=re.compile(r'^sbe-system-strategy-scout-[A-Za-z0-9_.-]+$')

def fingerprint(row):
    n=row.get('syscr_per_second'); b=row.get('rchar_per_second')
    if not isinstance(n,(int,float)) or not isinstance(b,(int,float)) or n<=0 or b<0:return None
    avg=b/n
    return {'bytes_per_read':round(avg,2),'page_like_4096':abs(avg-4096)<=40.96,'logical_reads_per_second':n,'logical_bytes_per_second':b,'physical_read_bytes_per_second':row.get('read_bytes_per_second'),'tid':row.get('tid')}

def extract(text,file):
    funcs=list(FN.finditer(text)); out=[]
    for m in LITERAL.finditer(text):
        s=m[2] if m[2] is not None else re.sub(r'\\\r?\n\s*','',m[3])
        if m[2] is None:s=s.replace(r'\n',' ').replace(r'\"','"')
        s=' '.join(s.split())
        if not re.match(r'(?i)^SELECT\b',s) or len(s)>12000:continue
        # Dynamic format strings and multi-statement fragments are not executable candidates.
        if any(x in s for x in ('{','}',';')):continue
        prev=[f for f in funcs if f.start()<m.start()]; f=prev[-1].group(1) if prev else '<unknown>'
        out.append({'file':file,'line':text.count('\n',0,m.start())+1,'function':f,'sql':s,'id':hashlib.sha256(s.encode()).hexdigest()[:16]})
    return out

def candidates(root,evidence):
    names={c['function']:c.get('v8_rank',0) for g in evidence.get('groups',{}).values() for c in g.get('candidates',[])}
    rows=[]; coverage=[]
    for file in FILES:
        p=root/file
        if not p.is_file() or p.stat().st_size>2_000_000:coverage.append({'file':file,'status':'MISSING_OR_OVERSIZE'});continue
        t=p.read_text(errors='replace'); q=extract(t,file); coverage.append({'file':file,'sha256':hashlib.sha256(t.encode()).hexdigest(),'queries':len(q)});rows.extend(q)
    for q in rows:q['source_rank']=names.get(q['function'],0)
    rows.sort(key=lambda q:(-q['source_rank'],q['file'],q['line']))
    # Keep provenance of duplicates but explain each distinct SQL only once.
    unique={}
    for q in rows:
        if q['id'] not in unique:unique[q['id']]={**q,'locations':[]}
        unique[q['id']]['locations'].append({k:q[k] for k in ('file','line','function')})
    return list(unique.values())[:80],coverage,len(unique)

def load(p):
    with zipfile.ZipFile(p) as z:
        i=z.getinfo('evidence.json')
        if i.file_size>20_000_000:raise ValueError('oversize V8 evidence')
        return json.loads(z.read(i))

PROBE=r'''import json,sqlite3,sys,time,os
x=json.load(sys.stdin); p=x['path']; out={'path':p,'plans':[],'status':'UNKNOWN'}
try:
 c=sqlite3.connect('file:'+p+'?mode=ro',uri=True,timeout=1); c.execute('PRAGMA query_only=ON'); c.execute('PRAGMA busy_timeout=1000')
 deadline=time.monotonic()+12
 c.set_progress_handler(lambda: int(time.monotonic()>deadline),1000)
 out['page_size']=c.execute('PRAGMA page_size').fetchone()[0];out['page_count']=c.execute('PRAGMA page_count').fetchone()[0]
 out['file_bytes']=os.path.getsize(p);out['wal_bytes']=os.path.getsize(p+'-wal') if os.path.exists(p+'-wal') else None
 out['schema']=c.execute("SELECT type,name,tbl_name,sql FROM sqlite_master WHERE type IN ('table','index') LIMIT 250").fetchall()
 try:out['stat1']=c.execute('SELECT tbl,idx,stat FROM sqlite_stat1 LIMIT 250').fetchall()
 except sqlite3.Error:out['stat1']=None
 for q in x['queries']:
  if time.monotonic()>deadline:break
  r={'id':q['id'],'variants':[]};sql='EXPLAIN QUERY PLAN '+q['sql'];n=0
  try:c.execute(sql).fetchall()
  except sqlite3.ProgrammingError as e:
   import re
   m=re.search(r'uses (\d+)',str(e));n=int(m[1]) if m else -1
  except sqlite3.Error:pass
  if 0<=n<=64:
   for label,args in [('null',[None]*n),('integer',[1]*n)] if n else [('none',[])]:
    try:r['variants'].append({'binding':label,'plan':c.execute(sql,args).fetchall()})
    except sqlite3.Error as e:r['variants'].append({'binding':label,'error':str(e)[:300]})
  else:r['error']='unsupported binding shape'
  out['plans'].append(r)
 out['status']='OBSERVED';c.close()
except (sqlite3.Error,OSError) as e:out['error']=str(e)[:500]
print(json.dumps(out))'''

def command(args,timeout=15,stdin=None):
    p=subprocess.run(args,input=stdin,text=True,capture_output=True,timeout=timeout);return p.returncode,p.stdout,p.stderr

def inspect_worker(name,queries,image):
    result={'container':name,'status':'UNKNOWN'}
    try:
        def ident():
            rc,s,e=command(['docker','inspect','--format','{{.Id}} {{.State.StartedAt}} {{.RestartCount}} {{.Image}}',name]);return s.strip() if rc==0 else None
        before=ident();result['identity_before']=before
        if not before:return result
        rc,s,e=command(['docker','exec',name,'sh','-c','for f in /proc/1/fd/*; do readlink "$f" 2>/dev/null || :; done'])
        paths=sorted({x for x in s.splitlines() if DB.fullmatch(x)}) if not rc else []
        result['open_worker_databases']=paths
        if len(paths)!=1:result['reason']='expected exactly one open worker database';return result
        rc,s,e=command(['docker','run','--rm','-i','--pull=never','--network','none','--read-only','--memory','128m','--cpus','0.25','--pids-limit','32','--cap-drop','ALL','--security-opt','no-new-privileges','--volumes-from',name+':ro',image,'python','-c',PROBE],35,json.dumps({'path':paths[0],'queries':queries}))
        result['identity_after']=ident()
        if rc or not result['identity_after'] or before!=result['identity_after']:result['reason']=('container identity changed' if before!=result['identity_after'] else e or s)[:500];return result
        result['database']=json.loads(s);result['status']=result['database']['status']
    except (OSError,ValueError,subprocess.TimeoutExpired) as e:result['reason']=str(e)[:500]
    return result

def rank(queries,workers):
    out=[]
    for q in queries:
        observations=[]
        for w in workers:
            if w['status']!='OBSERVED':continue
            for p in w['database']['plans']:
                if p['id']!=q['id']:continue
                for v in p['variants']:
                    if 'plan' not in v:continue
                    details=[str(r[-1]) for r in v['plan']]; flags=[]
                    if any(re.search(r'\bSCAN\b',d) for d in details):flags.append('SCAN')
                    if any('TEMP B-TREE' in d for d in details):flags.append('TEMP_SORT')
                    observations.append({'container':w['container'],'binding':v['binding'],'flags':flags,'plan':details})
        if observations:
            score=q['source_rank']+max(len(o['flags']) for o in observations)*4
            out.append({**q,'rank':score,'observations':observations})
    return sorted(out,key=lambda q:-q['rank'])

def main():
    p=argparse.ArgumentParser();p.add_argument('--current',required=True);p.add_argument('--container',action='append',default=[]);p.add_argument('--image',default='python:3.12-slim');p.add_argument('--out',type=pathlib.Path,default=v8.DOWNLOADS);a=p.parse_args()
    if not 1<=len(a.container)<=3 or not all(NAME.fullmatch(n) for n in a.container):p.error('supply 1–3 Scout container names')
    evidence=load(a.current);queries,coverage,total=candidates(ROOT,evidence)
    print(f'[SOURCE] {len(queries)} of {total} distinct literal SELECT queries',flush=True)
    profiles={r['container']:r for r in evidence.get('profiles',[])};workers=[]
    # Sequential probes avoid additional simultaneous SQLite readers.
    for n in a.container:
        print('[EXPLAIN]',n,flush=True);w=inspect_worker(n,queries,a.image);r=profiles.get(n,{})
        w['historical_fingerprints']=[f for t in r.get('threads',[]) if (f:=fingerprint(t))] if r.get('status')=='OBSERVED' else []
        w['historical_profile_identity']=r.get('identity_before');w['historical_identity_matches']=bool(r.get('identity_before') and r.get('identity_before')==w.get('identity_before'));workers.append(w)
    ranked=rank(queries,workers);d={'coverage':coverage,'distinct_queries':total,'queries':queries,'workers':workers,'ranked':ranked,'limitations':['EXPLAIN only; no extracted SELECT executed. Generic NULL/integer bindings are not actual workload values.','sqlite_stat1 estimates may be stale or unavailable; no full counts.','Historical read fingerprints do not identify the SQL executed. Working-tree source may differ from deployed image.','Lexical extraction omits dynamic SQL, CTEs and other files. SCAN may be cheap or bounded.']}
    lines=['# V9 Scout database evidence',*d['limitations']]
    for w in workers:
        db=w.get('database',{});lines.append(f"\n{w['container']}: {w['status']} page size={db.get('page_size')} pages={db.get('page_count')} WAL bytes={db.get('wal_bytes')}")
        if w.get('reason') or db.get('error'):lines.append(str(w.get('reason') or db.get('error')))
        for f in w['historical_fingerprints'][:2]:lines.append('  Historical '+json.dumps(f))
        lines.append('  sqlite_stat1: '+('available (see evidence)' if db.get('stat1') is not None else 'unavailable'))
    for q in ranked[:12]:
        lines.append(f"\n{q['file']}:{q['line']} {q['function']} score={q['rank']}\n  {q['sql'][:300]}")
        for o in q['observations'][:3]:lines.append('  '+o['container']+' '+o['binding']+' '+', '.join(o['plan'])[:250])
    lines.append('\nNo operation-level runtime attribution established. Full evidence: evidence.json.')
    a.out.mkdir(parents=True,exist_ok=True);out=pathlib.Path(tempfile.mkdtemp(prefix=datetime.datetime.now().strftime('sbe-diagnose-v9-%Y%m%d-%H%M%S-'),dir=a.out));(out/'evidence.json').write_text(json.dumps(d,indent=2));(out/'repair-brief.txt').write_text('\n'.join(lines)+'\n');print('\n'.join(lines));print('Archive:',shutil.make_archive(str(out),'zip',out));return 0 if all(w['status']=='OBSERVED' for w in workers) else 1
if __name__=='__main__':raise SystemExit(main())
