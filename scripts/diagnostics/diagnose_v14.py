#!/usr/bin/env python3
"""Condition-level investigations. Existing GET status only; no replay or mutations requested."""
import argparse, datetime as dt, json, pathlib, re, subprocess, sys, tempfile, zipfile
ROOT=pathlib.Path(__file__).resolve().parents[2]
OUT=pathlib.Path('/mnt/c/Users/ronni/Downloads')
RULES={
 'STRATEGY_PROFILE_REJECTED': {'pattern':r'strategy or profile is no longer enabled','source':'src/rust/auto_trader/src/auto_trader/api/http_routes.rs','method':'receive_strategy_decision','predicates':['global_enabled','strategy_member','parameters_match','version_match'],'upstream':'AutoTrader active profile set -> live profile publication -> Strategy worker applied profile -> decision report','bead':'sbe_ts-tcc0.3'},
 'AUDIT_PERSISTENCE': {'pattern':r'audit.{0,100}(timeout|timed out|unavailable|failed|unhealthy|degraded)|audit persistence','source':'src/rust/insights/src/signal_engine/store/signal_store_database.rs','method':'send_audit_write','predicates':['audit_healthy','audit_failure_latched'],'upstream':'AutoTrader enqueue -> batch send -> Insights writer -> commit -> acknowledgement','bead':'sbe_ts-aczk'},
}

def load(path):
    if path.suffix=='.zip':
        with zipfile.ZipFile(path) as z:
            for name in ('evidence.json','report.json'):
                if name in z.namelist():
                    if z.getinfo(name).file_size>32_000_000:raise ValueError('report exceeds size cap')
                    return json.loads(z.read(name))
        raise ValueError('report JSON missing')
    if path.stat().st_size>32_000_000:raise ValueError('report exceeds size cap')
    return json.loads(path.read_text())

def probe(root):
    code="import sys,json;sys.path.insert(0,sys.argv[1]);from common import api;print(json.dumps(api('autotrader','status')))"
    stamp=dt.datetime.now(dt.timezone.utc).isoformat()
    try:
        p=subprocess.run([sys.executable,'-c',code,str(root/'scripts/local')],cwd=root,capture_output=True,text=True,timeout=25)
        if p.returncode or len(p.stdout)>5_000_000:raise ValueError('status probe failed or oversized')
        d=json.loads(p.stdout)
        if d.get('application_status')!=200 or not isinstance(d.get('body'),dict):raise ValueError('unverified status response')
        b=d['body']; fields=('enabled','strategies','entries_paused','audit_healthy','audit_failure_latched','decision_audit_queue_depth','execution_audit_queue_depth','audit_dropped_events','audit_coalesced_decisions','last_decision_at','decisions_since_trade','decision_audit_in_flight_events','execution_audit_in_flight_events')
        return {'status':'COLLECTED','started_at':stamp,'observed_at':dt.datetime.now(dt.timezone.utc).isoformat(),'body':{k:b[k] for k in fields if k in b}}
    except Exception as e:return {'status':'BLOCKED','started_at':stamp,'reason':str(e)[:300]}

def check(name,value,scope,detail):
    return {'condition':name,'result':('PASS' if value else 'FAIL') if type(value) is bool else 'UNKNOWN','scope':scope,'detail':detail}

def groups(d):
    if 'packets' in d:return [p['group'] for p in d['packets'] if isinstance(p.get('group'),dict)]
    return d.get('groups',[])

def investigate(data,status):
    b=status.get('body',{}) if status.get('status')=='COLLECTED' else {}; results=[]
    for g in groups(data):
        msg=g.get('example',{}).get('message',g.get('signature','')); svc=g.get('service','');
        for rid,r in RULES.items():
            if not re.search(r['pattern'],msg,re.I):continue
            checks=[]; missing=[]
            if rid=='STRATEGY_PROFILE_REJECTED':
                # Exact worker naming convention, no guessing from partial substrings.
                m=re.fullmatch(r'sbe-system-strategy-live-(.+)-\d+',svc); strategy=m[1] if m else None
                checks.append(check('global_enabled',b.get('enabled'),'CURRENT_STATUS','AutoTrader status.enabled'))
                ss=b.get('strategies'); member=strategy in ss if strategy and isinstance(ss,list) and all(isinstance(s,str) for s in ss) else None
                checks.append(check('strategy_member',member,'CURRENT_STATUS',f'Exact worker strategy {strategy!r} in status.strategies'))
                checks.append(check('parameters_match',None,'REJECTION_TIME','Need server-computed profile_id hash consistency for exact rejected report; do not reproduce hash approximately'))
                checks.append(check('version_match',None,'REJECTION_TIME','Need authoritative profile ID/version/symbol and rejected report tuple, including fallback branch'))
                missing=['At receive_strategy_decision rejection, expose all four predicate booleans, event_id, strategy, profile_id, profile_version, profile_symbol, authoritative expected profile tuple(s) or bounded mismatch reasons, timestamp and build/process identity. Capture under same settings lock; no full payload logging.','Trace profile publication, worker receipt and application using exact profile identity/version. Current settings cannot establish historical cause.']
            else:
                checks.append(check('audit_healthy',b.get('audit_healthy'),'CURRENT_STATUS','Current audit health flag'))
                latch=b.get('audit_failure_latched');checks.append(check('audit_not_latched',not latch if type(latch) is bool else None,'CURRENT_STATUS','Historical loss latch is not proof of current writer failure'))
                missing=['Need coherent enqueue/send/commit/ack counters and batch identity; queue depth or decision counter alone cannot identify failed boundary.','Need timestamped failure-stage reason, writer queue wait, commit duration and acknowledgement latency for matching batch. Preserve loss watermark.']
            results.append({'rule':rid,'service':svc,'count':g.get('count'),'first':g.get('first'),'last':g.get('last'),'signature':g.get('signature',msg)[:600],'checks':checks,'historical_cause':'UNKNOWN','current_failed_conditions':[c['condition'] for c in checks if c['result']=='FAIL' and c['scope']=='CURRENT_STATUS'],'missing_evidence':missing,'source':r['source'],'method':r['method'],'upstream':r['upstream'],'bead':r['bead']})
    return {'version':'14','status_probe':status,'investigations':results[:20],'matched_count':len(results),'limitations':'Current status is not rejection-time evidence. No historical cause inferred. Unsupported signatures remain uninvestigated. No automatic remediation.'}

def render(d):
    lines=['# V14 condition-level repair brief',d['limitations'],f"Status probe: {d['status_probe']['status']} | matched investigations: {d['matched_count']}"]
    if not d['investigations']:lines.append('No supported error signature matched; UNKNOWN, not healthy.')
    for x in d['investigations'][:5]:
        lines.extend(['',f"{x['rule']} | {x['service']} | observed {x['count']}",f"Historical cause: {x['historical_cause']}",f"Source: {x['source']}::{x['method']} | {x['bead']}"])
        for c in x['checks']:lines.append(f"  {c['result']} {c['condition']} [{c['scope']}] {c['detail']}")
        lines.append('Upstream: '+x['upstream']);lines.extend('Missing: '+m for m in x['missing_evidence'])
    return '\n'.join(lines)+'\nFull evidence: evidence.json\n'

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--current',required=True,type=pathlib.Path);p.add_argument('--root',type=pathlib.Path,default=ROOT);p.add_argument('--out',type=pathlib.Path,default=OUT);p.add_argument('--offline',action='store_true');a=p.parse_args();d=load(a.current)
    print('[RULES] matching historical error signatures',flush=True)
    status={'status':'NOT_REQUESTED'} if a.offline else probe(a.root)
    r=investigate(d,status);a.out.mkdir(parents=True,exist_ok=True);folder=pathlib.Path(tempfile.mkdtemp(prefix='sbe-diagnose-v14-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S')+'-',dir=a.out));(folder/'repair-brief.txt').write_text(render(r));(folder/'evidence.json').write_text(json.dumps(r,indent=2));z=folder.with_suffix('.zip')
    with zipfile.ZipFile(z,'w',zipfile.ZIP_DEFLATED) as f:
        for x in folder.iterdir():f.write(x,x.name)
    print(render(r));print('Archive:',z)
if __name__=='__main__':main()
