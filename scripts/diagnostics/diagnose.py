#!/usr/bin/env python3
"""Read-only diagnostic coordinator. No model calls or trading mutations."""
import argparse, concurrent.futures as cf, datetime as dt, json, pathlib, re, subprocess, tempfile, time
from diagnose_resources import parse_top, findings
import sys, shutil
from diagnose_contracts import decode, interpret, audit_status
ROOT=pathlib.Path(__file__).resolve().parents[2]
LOCAL=ROOT/'scripts/local'
RULES={
 'pipeline': [('trading_health','auto_trader/src/auto_trader/api/http_routes.rs','spawn_decision_audit_worker')],
 'financial': [('financial_health','position_management/src/positions/position_reporting.rs','unknown_no_exact_barrier_link'),('financial_reconciliation','position_management/src/positions/positions_routes.rs','paper-execution-reconciliation')],
 'trade': [('trade_lifecycle','auto_trader/src/auto_trader/lifecycle_recovery_tests.rs','action_fill_cashflow_fx_evidence')],
 'funnel': [('entry_starvation','insights/src/signal_engine/store/signal_store_routes.rs','auto-trader-funnel')],
 'learning': [('learning_readiness','learning/src/scout_coordinator.rs','aggregate_status'),('feedback_health','learning/src/scout_coordinator.rs','aggregate_status')],
}
def run(args, timeout=30):
    # Spool output locally rather than returning it to the model.
    with tempfile.TemporaryFile() as f:
        try:
            p=subprocess.run(args,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT,timeout=timeout)
            f.seek(0); data=f.read(2_000_001)
            return p.returncode,data[:2_000_000].decode(errors='replace'),len(data)>2_000_000
        except (OSError,subprocess.TimeoutExpired) as e: return -1,str(e),False

def result(code,status,observed,**kw): return dict(code=code,status=status,observed=observed,**kw)
def parse_kv(s):
    return {k:int(v) for k,v in re.findall(r'^([a-z_]+)\s+(\d+)$',s,re.M)}
def insights_memory_sample():
    try:
        from urllib.request import urlopen
        with urlopen('http://127.0.0.1:11004/internal/queue-metrics', timeout=3) as response:
            value=json.loads(response.read(65537))
        return value if isinstance(value,list) else {'error':'invalid application queue metrics'}
    except Exception as error:
        return {'error':str(error)[:300]}
def classify_worker(a,b,seconds):
    if a.get('id')!=b.get('id') or not a.get('id'): return None
    x,y=a.get('cpu',{}),b.get('cpu',{})
    if any(k not in z for z in (x,y) for k in ('nr_periods','nr_throttled')): return None
    periods=y['nr_periods']-x['nr_periods']; throttled=y['nr_throttled']-x['nr_throttled']
    return throttled/periods if periods>0 and 0<=throttled<=periods else None

def snapshot(pattern=None):
    rc,s,_=run(['docker','ps','--format','{{.Names}}'])
    if rc: return {},s
    names=[n for n in s.splitlines() if re.search(r'auto.?trader|insights|learning|position.?management|paper.?exchange|strategy|scout',n,re.I)]
    if pattern: names=[n for n in names if re.search(pattern,n,re.I)]
    def one(n):
        rc,identity,_=run(['docker','inspect','--format','{{.Id}} {{.Image}} {{.State.Pid}} {{.State.StartedAt}} {{.RestartCount}}',n],8)
        if rc:return n,{'error':identity}
        cmd='for f in memory.current memory.max memory.swap.current pids.current cpu.stat memory.stat io.stat; do echo ===$f; cat /sys/fs/cgroup/$f 2>/dev/null; done; echo ===process; cat /proc/1/status; echo ===process_io; cat /proc/1/io; true'
        rc,s,_=run(['docker','exec',n,'sh','-c',cmd],10)
        if rc:return n,{'error':s}
        sections=dict(re.findall(r'^===([^\n]+)\n(.*?)(?=^===|\Z)',s,re.M|re.S))
        def val(k):
            v=sections.get(k,'').strip();return int(v) if v.isdigit() else None
        rc2,top,_=run(['docker','top',n,'-eLo','pid,ppid,lwp,nlwp,pcpu,time,stat,wchan:24,comm'],10)
        rc3,end,_=run(['docker','inspect','--format','{{.Id}} {{.Image}} {{.State.Pid}} {{.State.StartedAt}} {{.RestartCount}}',n],8)
        if rc3 or end.strip()!=identity.strip():return n,{'error':'identity changed during probe'}
        parts=identity.split()
        app_memory=insights_memory_sample() if re.search('insights',n,re.I) else None
        return n,dict(id=identity.strip(),host_pid=int(parts[2]),restarts=int(parts[4]),top=parse_top(top) if not rc2 else None,memory=val('memory.current'),limit=val('memory.max'),swap=val('memory.swap.current'),pids=val('pids.current'),cpu=parse_kv(sections.get('cpu.stat','')),composition=parse_kv(sections.get('memory.stat','')),app_memory=app_memory,raw=sections,at=time.monotonic())
    with cf.ThreadPoolExecutor(max_workers=4) as pool:return dict(pool.map(one,names)),None

def writes(x):
    vals=re.findall(r'\bwbytes=(\d+)',x.get('raw',{}).get('io.stat',''));return sum(map(int,vals)) if vals else None

def compare(a,b,mode):
    rows=[]
    for n in sorted(set(a)|set(b)):
        x,y=a.get(n,{}),b.get(n,{})
        if mode=='workers' and not re.search('strategy|scout',n,re.I):continue
        if not x.get('id') or x.get('id')!=y.get('id'):
            rows.append(result('RESOURCE_SCOPE','UNKNOWN',n+' missing sample or container changed'));continue
        elapsed=y['at']-x['at']; ratio=classify_worker(x,y,elapsed)
        w1,w2=writes(x),writes(y); rate=(w2-w1)/elapsed*60/1e6 if elapsed>0 and w1 is not None and w2 is not None and w2>=w1 else None
        m,l=y.get('memory'),y.get('limit'); pct=100*m/l if m is not None and l else None
        metrics=dict(memory_pct=round(pct,1) if pct is not None else None,swap_bytes=y.get('swap'),pids=y.get('pids'),throttled_period_fraction=ratio,write_MB_min=round(rate,2) if rate is not None else None,seconds=round(elapsed,1))
        if 'insights' in n.lower(): metrics['application_memory']=y.get('app_memory')
        flags=[]
        if pct is not None and pct>=95:flags.append('memory pressure threshold')
        if ratio is not None and ratio>=.8:flags.append('CPU quota throttling threshold')
        if rate is not None and rate>=500:flags.append('high block writes threshold')
        
        metrics['pid_delta']=y['pids']-x['pids'] if isinstance(y.get('pids'),int) and isinstance(x.get('pids'),int) else None
        status='WARN' if flags else 'UNKNOWN' if pct is None else 'PASS'
        rows.append(result('RESOURCE_SAMPLE',status,n+': '+(', '.join(flags) or 'sample only; not application acceptance'),metrics=metrics))
    return rows or [result('RESOURCE_SCOPE','UNKNOWN','No matching containers')]

def adapter(group,entry,out):
    name,src,symbol=entry; print('[START]',name,file=sys.stderr,flush=True); path=LOCAL/(name+'.py'); target=ROOT/'src/rust'/src
    mapping=dict(source=str(target.relative_to(ROOT)),search=symbol,source_exists=target.is_file())
    if not path.is_file():return result(name,'BLOCKED','Existing adapter missing',**mapping)
    rc,s,truncated=run(['python3',str(path)],60)
    (out/(name+'.txt')).write_text(s)
    print('[DONE]',name,rc,file=sys.stderr,flush=True)
    # Existing tools have heterogeneous contracts; do not promote exit 0 to PASS.
    try:
        status,detail=interpret(decode(s)) if not truncated else ('BLOCKED','Output truncated')
    except (ValueError,OSError,TypeError,AttributeError):
        status,detail='BLOCKED',f'Unparseable diagnostic output (exit={rc}): '+s[-350:]
    if rc and status=='UNKNOWN':status='BLOCKED'
    return result(name,status,detail,evidence=str(out/(name+'.txt')),**mapping)

def live_audit(out):
    code="import sys,json;sys.path.insert(0,sys.argv[1]);from common import collect;print(json.dumps(collect('autotrader','status')))"
    rc,s,truncated=run(['python3','-c',code,str(LOCAL)],30)
    (out/'live-status.txt').write_text(s)
    try:
        obj=json.loads(s)
        if rc or truncated or obj.get('status')!='COLLECTED':raise ValueError(obj.get('error','collection failed'))
        body=obj['body']; status,detail=audit_status(body)
        fields={k:body.get(k) for k in ('enabled','entries_paused','last_decision_at','decisions_since_trade','audit_dropped_events','decision_audit_queue_depth','execution_audit_queue_depth')}
        return result('AT_AUDIT_HEALTH',status,detail,metrics=fields,evidence=obj.get('evidence'))
    except (ValueError,KeyError,TypeError,AttributeError) as e:return result('AT_AUDIT_HEALTH','BLOCKED',str(e)[:350])

def main():
    from diagnose_dispatch import dispatch
    handled=dispatch(sys.argv[1:])
    if len(sys.argv)>1 and sys.argv[1]=="health-raw":sys.argv[1]="all"
    if handled is not None: return handled
    if len(sys.argv)>1 and sys.argv[1] in ("quick","insights","audit","scouts","compare","repair","source"):
        import diagnose_v4
        return diagnose_v4.main(sys.argv[1:])
    p=argparse.ArgumentParser();p.add_argument('mode',choices=['all','pipeline','financial','trade','workers','performance','funnel','learning','regression','explain']);p.add_argument('code',nargs='?');p.add_argument('--seconds',type=int,default=30);p.add_argument('--baseline',type=pathlib.Path);p.add_argument('--current',type=pathlib.Path);p.add_argument('--json',action='store_true');p.add_argument('--out',type=pathlib.Path,default=pathlib.Path('/mnt/c/Users/ronni/Downloads')); a=p.parse_args()
    if not 5<=a.seconds<=300:p.error('--seconds must be 5–300')
    if a.mode=='explain':
        for g,entries in RULES.items():
            for name,src,symbol in entries:
                if a.code in (g,name):print(f'{name}: scripts/local/{name}.py; src/rust/{src}; search {symbol}')
        return 0
    a.out.mkdir(parents=True,exist_ok=True);out=pathlib.Path(tempfile.mkdtemp(prefix=dt.datetime.now().strftime('sbe-diagnose-%Y%m%d-%H%M%S-'),dir=a.out)); rows=[]
    if a.mode=='regression':
        if not a.baseline or not a.current:p.error('regression requires --baseline and --current report.json')
        old=json.loads(a.baseline.read_text());new=json.loads(a.current.read_text());rows=[result('REGRESSION','UNKNOWN','Review changes; workload equivalence not established',before=old['results'],after=new['results'])]
    else:
        groups=list(RULES) if a.mode=='all' else [a.mode] if a.mode in RULES else []
        with cf.ThreadPoolExecutor(max_workers=2) as pool:
            jobs=[pool.submit(adapter,g,e,out) for g in groups for e in RULES[g]]
            if a.mode in ('all','workers','performance'):
                print('[RESOURCE] Initial snapshot',file=sys.stderr,flush=True);x,err=snapshot();print('[RESOURCE] Sampling',a.seconds,'seconds',file=sys.stderr,flush=True);time.sleep(a.seconds);print('[RESOURCE] Final snapshot',file=sys.stderr,flush=True);y,err2=snapshot();(out/'resources.json').write_text(json.dumps([x,y],indent=2));rows.extend(compare(x,y,a.mode));
                for n in sorted(set(x)|set(y)):
                    if a.mode!='workers' or re.search('strategy|scout',n,re.I):rows.extend(findings(n,x.get(n,{}),y.get(n,{})))
                if err or err2:rows.append(result('DOCKER','BLOCKED',str(err or err2)))
            rows.extend(j.result() for j in jobs)
        if a.mode in ('all','pipeline'):rows.append(live_audit(out))
    report=dict(timestamp=dt.datetime.now(dt.timezone.utc).isoformat(),results=rows);f=out/'report.json';f.write_text(json.dumps(report,indent=2))
    archive=shutil.make_archive(str(out),'zip',out)
    print('Archive:',archive,file=sys.stderr,flush=True)
    if a.json:print(json.dumps(report))
    else:
        for r in rows:
            if r['status']!='PASS':print(r['status'],r['code'],r['observed'],json.dumps(r.get('metrics',{})))
        print('Evidence:',f)
    return 1 if any(r['status']!='PASS' for r in rows) else 0
if __name__=='__main__':raise SystemExit(main())
