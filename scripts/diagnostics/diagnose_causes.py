#!/usr/bin/env python3
"""Evidence-scoped root-cause investigation; no mutations or additional sampling required."""
import argparse, collections, datetime as dt, json, pathlib, re, tempfile, zipfile
from diagnose_v14 import probe, investigate, groups, check
ROOT=pathlib.Path(__file__).resolve().parents[2]
OUT=pathlib.Path('/mnt/c/Users/ronni/Downloads')
# Exact reported symptoms, not assertions about hidden implementation predicates.
RULES=[
 ('PROFILE_REJECTED',r'Strategy or profile is no longer enabled','SIM-03','AutoTrader profile admission','Check all four rejection-time predicates and authoritative profile publication/application.','src/rust/auto_trader/src/auto_trader/api/http_routes.rs','receive_strategy_decision'),
 ('STALE_DECISION',r'Strategy decision is stale','SIM-03','Strategy decision freshness rejected','Need exact report creation time, source candle time, receive time, freshness limit and clock basis; distinguish queue delay from stale source.','src/rust/auto_trader/src/auto_trader/api/http_routes.rs','receive_strategy_decision'),
 ('MARK_UNAVAILABLE',r'No fresh market mark for ([A-Z0-9]+-[A-Z0-9]+)','SIM-04','Paper Exchange reported no fresh mark','Need symbol, source book identity, book age, durable mark commit and PM receipt; distinguish no book, stale book, failed persistence and subscription gap.','src/rust/position_management/src/ledger/position_store_market_mark_pollers.rs',None),
 ('SCOUT_QUEUE',r'Learning Scout Evaluate durable queue saturated','SIM-03','Scout durable queue saturation reported','Need exact admission capacity predicate, enqueue/ack rates, oldest age, retry state and measured SQL duration; do not increase capacity blindly.','src/rust/strategy/src/scout_worker.rs','enqueue_learning_candidate_batch'),
 ('SCOUT_INGRESS',r'Learning Scout Evaluate ingress skipped signals without source identity or directional eligible scope','SIM-03','Scout ingress eligibility filter reported','Separate missing source identity from directional ineligibility for same input; valid filtering is not necessarily a defect.','src/rust/strategy/src/scout_worker.rs',None),
 ('LEDGER_INPUTS',r'Skipping AutoTrader ledger reconciliation for ([A-Z0-9]+-[A-Z0-9]+) because quantity, entry price, or entry fees are unavailable','SIM-04','Ledger reconciliation skipped','Need exact missing quantity/price/fee field and authoritative fill identity; never infer missing values.','src/rust/auto_trader',None),
 ('AUDIT_ERROR',r'audit.{0,100}(?:timeout|timed out|unavailable|failed|unhealthy|degraded)','SIM-00','Audit failure reported','Correlate exact enqueue/send/commit/ack attempt and latch watermark; queue depth alone cannot locate failure.','src/rust/insights',None),
]
# Exact field names from existing financial reconciliation adapter, not new API guesses.
FIN_FIELDS={'atomic_snapshot':'atomic snapshot proof','ledger_snapshot_consistent':'snapshot consistency proof','snapshot_id':'snapshot identity','execution_mode':'execution mode','fx_rates_updated_at_by_currency':'FX timestamp evidence','market_marks_consistency':'mark consistency evidence'}

def load_bundle(path):
    """Read selected evidence only; never extract paths or open referenced external files."""
    if not path:return {}
    path=pathlib.Path(path);result={}
    def accept(n):return n in ('report.json','evidence.json') or n.endswith(('/report.json','/evidence.json','/financial_reconciliation.txt')) or n=='financial_reconciliation.txt'
    if path.is_dir():
        for p in sorted(path.rglob('*')):
            n=p.relative_to(path).as_posix()
            if len(result)>=80:break
            if p.is_file() and not p.is_symlink() and accept(n) and p.stat().st_size<=32_000_000:
                try:result[n]=json.loads(p.read_text())
                except (ValueError,OSError):pass
    elif path.suffix=='.zip':
        with zipfile.ZipFile(path) as z:
            for i in z.infolist():
                if len(result)>=80:break
                if accept(i.filename) and i.file_size<=32_000_000:
                    try:result[i.filename]=json.loads(z.read(i))
                    except (ValueError,OSError):pass
    else:
        if path.stat().st_size>32_000_000:raise ValueError('input exceeds cap')
        result['report.json']=json.loads(path.read_text())
    return {k:v for k,v in result.items() if isinstance(v,dict)}

def select(bundle,predicate):
    return next(((n,v) for n,v in bundle.items() if predicate(n,v)),(None,{}))

def run(bundle,errors=None,status=None):
    health_name,h=select(bundle,lambda n,v: isinstance(v.get('results'),list))
    error_name,e=select(errors or bundle,lambda n,v: isinstance(v.get('groups'),list) or isinstance(v.get('packets'),list))
    status_name,s=select(bundle,lambda n,v:isinstance(v.get('status_probe'),dict))
    reused_status=status is None
    if status is None:status=s.get('status_probe',{'status':'NOT_REQUESTED'})
    findings=[]; coverage=[]
    def add(rule,scope,subject,condition,result,detail,next_step,source=None,method=None,**extra):
        findings.append(dict(rule=rule,scope=scope,subject=subject,condition=condition,result=result,detail=detail,next_step=next_step,source=source,method=method,**extra))
    # Snapshot admission status is not historical rejection evidence.
    b=status.get('body',{}) if status.get('status')=='COLLECTED' else {}
    audit=next((x for x in h.get('results',[]) if x.get('code')=='AT_AUDIT_HEALTH'),{})
    fallback=not b and bool(audit)
    if fallback:
        b=audit.get('metrics',{});status_name=health_name
    scope=('ARCHIVED_STATUS_PROBE' if reused_status else 'STATUS_PROBE') if status.get('status')=='COLLECTED' and not fallback else 'ARCHIVED_HEALTH'
    coverage.append({'input':'admission status','status':'AVAILABLE' if b else 'UNKNOWN','source':status_name})
    for key,expected,label in [('enabled',True,'global trading enabled'),('entries_paused',False,'new entries not paused'),('audit_healthy',True,'audit healthy'),('audit_failure_latched',False,'audit failure not latched')]:
        val=b.get(key);r='PASS' if type(val) is bool and val==expected else 'FAIL' if type(val) is bool else 'UNKNOWN'
        add('ADMISSION',scope,'AutoTrader',label,r,f'{key}={val!r}','Check exact admission pause owner/reason and clear only via approved recovery gate; audit flags independently.', 'src/rust/auto_trader/src/auto_trader/api/http_routes.rs')
    if audit.get('status')=='FAIL':add('AUDIT_GATE','ARCHIVED_HEALTH','AutoTrader','audit health or latch gate','FAIL',audit.get('observed',''),'Separate current writer health from retained loss latch. Need stage-specific counters.','src/rust/insights')
    # Reuse original exact profile predicate checks; no approximate profile ID calculation.
    old=investigate(e,status)
    for x in old['investigations']:
        if x['rule']!='STRATEGY_PROFILE_REJECTED':continue
        for c in x['checks']:
            add('PROFILE_PREDICATE', 'REJECTION_TIME' if c['scope']=='REJECTION_TIME' else scope,x['service'],c['condition'],c['result'],c['detail'],x['missing_evidence'][0],x['source'],x['method'])
    agg={}
    for g in groups(e):
        msg=g.get('example',{}).get('message',g.get('signature',''));svc=g.get('service','UNKNOWN')
        for rid,pat,bead,label,action,source,method in RULES:
            m=re.search(pat,msg,re.I)
            if not m:continue
            symbol=m.group(1).upper() if m.lastindex else None
            key=(rid,svc,symbol);a=agg.setdefault(key,{'count':0,'groups':0,'first':None,'last':None,'sample':msg[:500],'metrics':{},'meta':(bead,label,action,source,method)})
            a['count']+=g.get('count',0) if type(g.get('count')) is int else 0;a['groups']+=1
            if g.get('first'):a['first']=min(filter(None,[a['first'],g['first']]))
            if g.get('last'):a['last']=max(filter(None,[a['last'],g['last']]))
            for k,v in re.findall(r'\b(pending_batches|pending_bytes|oldest_age_ms|skipped|total)=(\d+)',msg):a['metrics'][k]=max(a['metrics'].get(k,0),int(v))
    for (rid,svc,symbol),a in sorted(agg.items(),key=lambda p:(p[0][0],-p[1]['count'],p[0][1])):
        bead,label,action,source,method=a.pop('meta');add(rid,'HISTORICAL_LOG',svc+(f' / {symbol}' if symbol else ''),label,'OBSERVED',a['sample'],action,source,method,bead=bead,upstream_cause='UNKNOWN',observations=a)
    coverage.append({'input':'error groups','status':'AVAILABLE' if error_name else 'UNKNOWN','source':error_name,'matched_groups':sum(x['groups'] for x in agg.values())})
    fn,f=select(bundle,lambda n,v:n.endswith('financial_reconciliation.txt'))
    f=f.get('result',f)
    coverage.append({'input':'financial adapter','status':'AVAILABLE' if fn else 'UNKNOWN','source':fn})
    if f:
        for k,label in FIN_FIELDS.items():
            val=f.get(k);r='BLOCKED' if val is None or val is False or val=={} else 'PRESENT_UNVERIFIED'
            add('FINANCIAL_CONTRACT','ARCHIVED_ADAPTER','Position Management / Paper Exchange',label,r,f'{k}: {str(val)[:180]}','Verify adapter mapping and authoritative source; presence is not acceptance.')
        for k,v in f.items():
            if isinstance(v,dict) and isinstance(v.get('blockers'),list):
                for blocker in v['blockers']:
                    if isinstance(blocker,str):add('FINANCIAL_CONTRACT','ARCHIVED_ADAPTER',k,blocker,'BLOCKED','Adapter explicitly reports missing/unusable evidence','Verify exact response schema and full history/epoch coverage before reconciling.')
    else:
        for x in h.get('results',[]):
            if x.get('code') in ('financial_health','financial_reconciliation','trade_lifecycle') and x.get('status')=='BLOCKED':add('FINANCIAL_CONTRACT','ARCHIVED_HEALTH',x['code'],'adapter acceptance','BLOCKED',x.get('observed',''),'Read adapter output and authoritative response contract; no inferred missing ledger.')
    # Explicit unknowns for requested domains without a verified event/contract.
    for rid,condition,action in [('CHECKPOINT','checkpoint continuity','Need stream identity, cursor, retained range, invalidation and reseed acknowledgement.'),('FX','FX freshness at entry/exit','Need exact currency pair, source timestamp, freshness threshold and fill identity.'),('SCOUT_ASSIGNMENT','Scout assignment applied','Need assignment generation, worker applied generation and receipt acknowledgement.')]:
        add(rid,'UNAVAILABLE','Relevant service',condition,'UNKNOWN','No verified condition-level evidence in this investigation.',action)
    return {'version':'1.3.0','mode':'root-cause','coverage':coverage,'findings':findings,'counts':dict(collections.Counter(x['result'] for x in findings)),'limitations':'Historical log observations are not current failures or unique message counts. Status snapshots are not rejection-time evidence. Missing financial evidence is not proof of ledger loss. No automatic remediation.'}

def render(r):
    lines=['# Condition-level root-cause brief',r['limitations'],str(r['counts'])]
    order={'FAIL':0,'OBSERVED':1,'BLOCKED':2,'UNKNOWN':3,'PRESENT_UNVERIFIED':4,'PASS':5}
    items=sorted(r['findings'],key=lambda x:(order.get(x['result'],9),-x.get('observations',{}).get('count',0)))
    # Keep one prominent example per rule, retain all details in JSON.
    used=set()
    for x in items:
        key=(x['rule'],x['result'])
        if key in used:continue
        used.add(key)
        lines.append(f"{x['result']} {x['rule']} [{x['scope']}] {x['subject']}: {x['condition']}")
        lines.append('  '+x['detail'][:300]);lines.append('  Next: '+x['next_step'])
        if x.get('source'):lines.append('  Candidate: '+x['source']+('::'+x['method'] if x.get('method') else ''))
    return '\n'.join(lines)+'\nAll per-condition and per-service findings: report.json\n'

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--current',type=pathlib.Path);p.add_argument('--errors-report',type=pathlib.Path);p.add_argument('--root',type=pathlib.Path,default=ROOT);p.add_argument('--out',type=pathlib.Path,default=OUT);p.add_argument('--offline',action='store_true');a=p.parse_args()
    if a.offline and not a.current and not a.errors_report:p.error('offline requires evidence')
    b=load_bundle(a.current);e=load_bundle(a.errors_report) if a.errors_report else None
    r=run(b,e,None if a.offline else probe(a.root));a.out.mkdir(parents=True,exist_ok=True);folder=pathlib.Path(tempfile.mkdtemp(prefix='sbe-diagnose-root-cause-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S-'),dir=a.out));(folder/'report.json').write_text(json.dumps(r,indent=2));(folder/'repair-brief.txt').write_text(render(r));z=folder.with_suffix('.zip')
    with zipfile.ZipFile(z,'w',zipfile.ZIP_DEFLATED) as f:
        for x in folder.iterdir():f.write(x,x.name)
    print(render(r));print('Archive:',z);return int(any(x['result'] in ('FAIL','BLOCKED','UNKNOWN','OBSERVED') for x in r['findings']))
if __name__=='__main__':raise SystemExit(main())
