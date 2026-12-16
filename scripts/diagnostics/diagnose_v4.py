"""Focused read-only diagnostics and compact repair briefs. Uses V3 probes."""
import argparse, datetime as dt, json, pathlib, re, shutil, subprocess, tempfile, time, uuid
import diagnose as v3
import diagnose_v5 as v5
import diagnose_v7 as v7

DOWNLOADS=pathlib.Path('/mnt/c/Users/ronni/Downloads')
STORE='src/rust/insights/src/signal_engine/store/'
MAP={
 'INSIGHTS_ANON_MEMORY_PRESSURE': ('sbe_ts-aczk', [STORE+'signal_store_audit.rs',STORE+'signal_store_routes.rs',STORE+'browser_rsocket.rs'], 'Bound overlapping historical reads; measure decoded allocation. Cause not established.'),
 'AT_AUDIT_HEALTH': ('sbe_ts-aczk', ['src/rust/auto_trader/src/auto_trader/api/http_routes.rs',STORE+'signal_store_database.rs'], 'Check durable writer acknowledgements and queue health; preserve loss watermark.'),
 'AUDIT_QUEUE_GROWTH': ('sbe_ts-aczk', ['src/rust/auto_trader/src/auto_trader/api/http_routes.rs',STORE+'signal_store_database.rs'], 'Measure enqueue and commit rates separately; net queue growth alone does not identify either.'),
 'AUDIT_NEW_DROPS': ('sbe_ts-aczk', ['src/rust/auto_trader/src/auto_trader/fills_and_audit.rs'], 'Trace new drops; do not clear historical loss evidence.'),
 'DURABLE_DECISION_STALE': ('sbe_ts-aczk', [STORE+'signal_store_audit.rs',STORE+'signal_store_database.rs'], 'Check durable decision progression, writer and upstream source continuity.'),
 'SCOUT_READ_AMPLIFICATION': ('sbe_ts-tcc0.3', ['src/rust/strategy/src/scout_worker.rs','src/rust/strategy/src/scouts/service.rs'], 'Attribute logical reads to file and operation before changing worker configuration.'),
 'SCOUT_CPU_SATURATED': ('sbe_ts-tcc0.3', ['src/rust/strategy/src/scout_worker.rs'], 'Compare worker progress and CPU quota with healthy peers.'),
 'PROCESS_IDENTITY_CHANGED': ('sbe_ts-tcc0.4', [], 'Inspect restart reason; discard cross-restart counter rates.'),
}

def durable():
    # Read only the newest event timestamp using existing stage/timestamp index.
    # Event timestamp is not commit timestamp. No count or historical payload scan.
    code='''import sqlite3,json\ndb=sqlite3.connect("file:/data/auto_trader_audit.sqlite?mode=ro",uri=True,timeout=1)\ndb.execute("PRAGMA query_only=ON")\nr=db.execute("SELECT timestamp,decision_id FROM auto_trader_audit WHERE stage=? ORDER BY timestamp DESC LIMIT 1",("decision",)).fetchone()\nprint(json.dumps({"timestamp_ms":r[0],"decision_id":r[1]} if r else {}))'''
    name='sbe-diagnose-'+uuid.uuid4().hex[:12]
    args=['docker','run','--rm','--pull','never','--name',name,'--network','none','--memory','128m','--cpus','0.25','--volumes-from','sbe-system-insights-1:ro','python:3.12-slim','python','-c',code]
    try:
        p=subprocess.run(args,capture_output=True,text=True,timeout=15)
        if p.returncode: return {'error':p.stderr[-400:]}
        return json.loads(p.stdout)
    except subprocess.TimeoutExpired:
        v3.run(['docker','rm','-f',name],5)
        return {'error':'read-only probe timed out'}
    except (OSError,ValueError) as e: return {'error':str(e)}

def numeric(v): return isinstance(v,(int,float)) and not isinstance(v,bool)

def audit_delta(a,b,da,db,elapsed,same):
    rows=[]; x=a.get('metrics',{});y=b.get('metrics',{})
    metrics={'seconds':round(elapsed,2),'identity_stable':same}
    for k in ('decision_audit_queue_depth','execution_audit_queue_depth','audit_dropped_events','decisions_since_trade','last_decision_at'):
        metrics[k+'_before']=x.get(k);metrics[k+'_after']=y.get(k)
    if same and elapsed>0:
        for k in ('decision_audit_queue_depth','execution_audit_queue_depth','audit_dropped_events'):
            if numeric(x.get(k)) and numeric(y.get(k)):
                d=y[k]-x[k]
                if k=='audit_dropped_events' and d<0: continue
                metrics[k+'_delta']=d
                metrics[k+'_net_per_second']=round(d/elapsed,3)
        if any(metrics.get(k+'_delta',0)>0 for k in ('decision_audit_queue_depth','execution_audit_queue_depth')):rows.append(v3.result('AUDIT_QUEUE_GROWTH','WARN','Net queue grew; enqueue/commit rates not independently known',metrics=metrics))
        if metrics.get('audit_dropped_events_delta',0)>0:rows.append(v3.result('AUDIT_NEW_DROPS','FAIL','Reported drop counter increased',metrics=metrics))
    rows.append(v3.result('AUDIT_DELTA','UNKNOWN','Net counters only; no independent enqueue/commit or acknowledgement latency instrumentation',metrics=metrics))
    t=db.get('timestamp_ms'); old=da.get('timestamp_ms'); now=time.time()*1000
    if numeric(t) and 0<t<=now+5000:
        age=(now-t)/1000
        rows.append(v3.result('DURABLE_DECISION_STALE' if age>300 else 'DURABLE_DECISION_WATERMARK','WARN' if age>300 else 'UNKNOWN','Newest retained decision event timestamp; not commit time or completeness proof',metrics={'age_seconds':round(age,1),'advanced':t>old if numeric(old) else None,'before':old,'after':t}))
    else:rows.append(v3.result('DURABLE_DECISION_WATERMARK','BLOCKED',db.get('error','No valid retained decision timestamp')))
    return rows

def brief(report):
    rows=report.get('results',[]); groups={}
    for r in rows:
        if r.get('status')=='PASS':continue
        groups.setdefault(r['code'],[]).append(r)
    lines=['# Diagnostic repair brief','Evidence: '+str(report.get('timestamp','unknown')),'Thresholds are provisional. No application acceptance inferred.']
    for code,rs in sorted(groups.items(),key=lambda kv:(0 if any(r['status']=='FAIL' for r in kv[1]) else 1 if kv[0] in MAP else 2,kv[0])):
        r=rs[0];lines.append(f"\n{r['status']} {code} ({len(rs)}): {r['observed'][:240]}")
        if r.get('metrics'):lines.append(json.dumps(r['metrics'],separators=(',',':'))[:400])
        if code in MAP:
            bead,files,action=MAP[code];lines.append(bead+' | '+action)
            lines.extend('  '+f for f in files if (v3.ROOT/f).is_file())
        if len('\n'.join(lines))>5200:lines.append('Additional findings in full report.');break
    return '\n'.join(lines)+'\n'

def read_report(path):
    return v5.load_report(path)

def _old_read_report(path):
    p=pathlib.Path(path)
    if p.is_dir():p=p/'report.json'
    if p.stat().st_size>20_000_000:raise ValueError('Report exceeds 20 MB')
    return json.loads(p.read_text())

def regression(old,new):
    def samples(r):return {x['observed'].split(': ',1)[0]:x.get('metrics',{}) for x in r.get('results',[]) if x.get('code')=='RESOURCE_SAMPLE'}
    a,b=samples(old),samples(new);rows=[]
    for n in sorted(a.keys()&b.keys()):
        fields={}
        for k in ('memory_pct','swap_bytes','write_MB_min','throttled_period_fraction'):
            x,y=a[n].get(k),b[n].get(k)
            if numeric(x) and numeric(y):fields[k]={'before':x,'after':y,'delta':round(y-x,3)}
        rows.append(v3.result('REGRESSION_SAMPLE','UNKNOWN',n+': descriptive comparison only; workload and image equivalence not established',metrics=fields))
    return rows or [v3.result('REGRESSION_SAMPLE','BLOCKED','No matching valid resource samples')]

def valid_sample_duration(seconds):
    return 5 <= seconds <= 900

def main(argv=None):
    p=argparse.ArgumentParser();p.add_argument('mode',choices=['quick','insights','audit','scouts','compare','repair','source']);p.add_argument('--seconds',type=int,default=30);p.add_argument('--out',type=pathlib.Path,default=DOWNLOADS);p.add_argument('--baseline');p.add_argument('--current');p.add_argument('--no-baseline',action='store_true');p.add_argument('--no-source',action='store_true');p.add_argument('--no-navigation',action='store_true');p.add_argument('--compiler-log',type=pathlib.Path);a=p.parse_args(argv)
    if not valid_sample_duration(a.seconds):p.error('seconds must be 5–900')
    if a.mode in ('compare','repair','source') and not a.current:p.error('--current report.json required')
    if a.mode=='compare' and not a.baseline:p.error('--baseline report.json required')
    a.out.mkdir(parents=True,exist_ok=True);out=pathlib.Path(tempfile.mkdtemp(prefix=dt.datetime.now().strftime('sbe-diagnose-v7-%Y%m%d-%H%M%S-'),dir=a.out));rows=[];raw={}
    if a.mode in ('repair','source'):
        original=read_report(a.current);rows=original['results'];raw={'source_report':str(a.current),'source_timestamp':original.get('timestamp'),'source_mode':original.get('mode')} 
    elif a.mode=='compare':rows=regression(read_report(a.baseline),read_report(a.current))
    elif a.mode=='quick':
        print('[QUICK] AutoTrader status and container inventory',flush=True);rows.append(v3.live_audit(out));rc,s,_=v3.run(['docker','ps','-a','--format','{{.Names}} | {{.Status}}'],8);raw['containers']=s
        rows.append(v3.result('CONTAINER_INVENTORY','UNKNOWN' if rc==0 else 'BLOCKED','Container inventory only; inspect raw evidence'))
        if rc==0:
            for line in s.splitlines():
                if re.search(r'\(unhealthy\)|\bRestarting\b|\bExited\b',line):rows.append(v3.result('CONTAINER_STATUS','WARN',line))
    else:
        pattern={'insights':'insights|auto.?trader','audit':'insights|auto.?trader','scouts':'scout'}[a.mode];audit=a.mode!='scouts'
        print('[START] targeted resource snapshot',flush=True);x,e=v3.snapshot(pattern);t=time.monotonic();aa=v3.live_audit(out) if audit else {};ta=time.monotonic();da=durable() if audit else {}
        if audit and (out/'live-status.txt').exists(): (out/'live-status.txt').rename(out/'live-status-before.txt')
        print('[SAMPLE]',a.seconds,'seconds',flush=True);time.sleep(a.seconds)
        print('[END] targeted resource snapshot',flush=True);y,f=v3.snapshot(pattern);ab=v3.live_audit(out) if audit else {};tb=time.monotonic();db=durable() if audit else {}
        raw={'before':x,'after':y,'durable_before':da,'durable_after':db,'audit_before':aa,'audit_after':ab}
        rows.extend(v3.compare(x,y,'workers' if a.mode=='scouts' else 'performance'))
        for n in sorted(x.keys()|y.keys()):rows.extend(v3.findings(n,x.get(n,{}),y.get(n,{})))
        if e or f:rows.append(v3.result('DOCKER','BLOCKED',str(e or f)))
        if audit:
            names=[n for n in x if re.search('auto.?trader',n,re.I)];same=len(names)==1 and bool(x[names[0]].get('id')) and x[names[0]]['id']==y.get(names[0],{}).get('id')
            rows.append(ab);rows.extend(audit_delta(aa,ab,da,db,tb-ta,same))
            ix=[n for n in x if 'insights' in n and 'maintenance' not in n]; stable=len(ix)==1 and bool(x[ix[0]].get('id')) and x[ix[0]]['id']==y.get(ix[0],{}).get('id')
            v5.add_audit_evidence(rows,aa,ab,da,db,tb-ta,same,stable)
    report={'timestamp':dt.datetime.now(dt.timezone.utc).isoformat(),'mode':a.mode,'results':rows,'raw':raw}
    report['version']=7;report['scout_ranking']=v5.ranking(report)
    if a.mode not in ('quick','compare','repair','source') and not a.no_baseline:
        bp,br=(pathlib.Path(a.baseline),read_report(a.baseline)) if a.baseline else v5.baseline(a.out,a.mode,out)
        if br:report['comparison']={'baseline':str(bp),'resources':regression(br,report),'restarts':v5.restart_delta(br,report)}
    MAP['AUDIT_PROGRESS_DISCREPANCY']=MAP['DURABLE_DECISION_STALE']
    if not a.no_source and a.mode!='compare':
        print('[SOURCE] bounded candidate investigation',flush=True)
        source=v7.investigate(report,v3.ROOT,not a.no_navigation,a.compiler_log)
        (out/'source-investigation.json').write_text(json.dumps(source,indent=2))
        (out/'source-brief.txt').write_text(v7.brief(source))
        report['source_candidate_counts']={k:len(v['candidates']) for k,v in source['groups'].items()}
    (out/'report.json').write_text(json.dumps(report,indent=2));text=v5.brief(report,MAP,v3.ROOT);(out/'repair-brief.txt').write_text(text);archive=shutil.make_archive(str(out),'zip',out);print(text);
    if (out/'source-brief.txt').exists():print((out/'source-brief.txt').read_text())
    print('Report:',out/'report.json');print('Archive:',archive)
    return int(any(r['status'] in ('FAIL','BLOCKED','WARN') for r in rows))
if __name__=='__main__':raise SystemExit(main())
