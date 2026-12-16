"""V5 report enrichment. No live writes, no model calls, no inferred commit rates."""
import json, math, pathlib, zipfile, datetime as dt
from collections import defaultdict

MAX_REPORT=20_000_000

def num(v): return isinstance(v,(int,float)) and not isinstance(v,bool) and math.isfinite(v)

def load_report(path):
    p=pathlib.Path(path)
    if p.is_dir(): p=p/'report.json'
    if p.suffix=='.zip':
        with zipfile.ZipFile(p) as z:
            i=z.getinfo('report.json')
            if i.file_size>MAX_REPORT: raise ValueError('Report too large')
            data=z.read(i)
    else:
        if p.stat().st_size>MAX_REPORT: raise ValueError('Report too large')
        data=p.read_bytes()
    r=json.loads(data)
    if not isinstance(r,dict) or not isinstance(r.get('results'),list): raise ValueError('Invalid report')
    return r

def service(r): return r.get('observed','').split(': ',1)[0]

def ranking(report):
    workers={}
    for r in report.get('results',[]):
        if r.get('code') not in ('PROCESS_SAMPLE','RESOURCE_SAMPLE','SCOUT_CPU_SATURATED','SCOUT_READ_AMPLIFICATION'): continue
        n=service(r)
        if 'scout' not in n: continue
        w=workers.setdefault(n,{'worker':n})
        w.update({k:v for k,v in r.get('metrics',{}).items() if v is not None})
    return sorted(workers.values(),key=lambda w:(-w.get('syscr_per_second',-1),w['worker']))

def restart_delta(old,new):
    a=old.get('raw',{}).get('after',{}); b=new.get('raw',{}).get('after',{}); out=[]
    for n in sorted(a.keys()&b.keys()):
        x,y=a[n],b[n]; xi=x.get('id','').split(); yi=y.get('id','').split()
        if len(xi)!=5 or len(yi)!=5: continue
        if xi[0]!=yi[0]: out.append({'service':n,'status':'REPLACED','restart_delta':None});continue
        u,v=x.get('restarts'),y.get('restarts')
        if num(u) and num(v) and v>=u: out.append({'service':n,'status':'OBSERVED','restart_delta':v-u,'identity_changed':xi!=yi})
    return out

def baseline(out,mode,current):
    for p in sorted(pathlib.Path(out).glob('sbe-diagnose-v[4567]-*/report.json'),key=lambda p:p.stat().st_mtime,reverse=True):
        if p.parent==current: continue
        try:
            r=load_report(p)
            if r.get('mode')==mode and r.get('raw',{}).get('after'): return p,r
        except (ValueError,OSError,KeyError): continue
    return None,None

def add_audit_evidence(rows,aa,ab,da,db,elapsed,same,insights_same):
    from diagnose import result
    x,y=aa.get('metrics',{}),ab.get('metrics',{}); fields={}
    if same and elapsed>0:
        for k in ('decisions_since_trade','audit_dropped_events'):
            u,v=x.get(k),y.get(k)
            if num(u) and num(v) and v>=u: fields[k+'_delta']=v-u;fields[k+'_per_second']=round((v-u)/elapsed,3)
    t,u=da.get('timestamp_ms'),db.get('timestamp_ms')
    fields['retained_event_advanced']=u>t if insights_same and num(t) and num(u) else None
    fields['enqueue_rate']=None;fields['commit_rate']=None;fields['ack_latency_ms']=None
    stalled=fields.get('decisions_since_trade_delta',0)>0 and fields['retained_event_advanced'] is False
    rows.append(result('AUDIT_PROGRESS_DISCREPANCY' if stalled else 'AUDIT_COUNTER_EVIDENCE','WARN' if stalled else 'UNKNOWN','Decision counter is not an audit enqueue count; retained event time is not commit time. Independent instrumentation unavailable.',metrics=fields))

TESTS={
 'INSIGHTS_ANON_MEMORY_PRESSURE':['decision_audit_window_tests','archive_reader_tests'],
 'AT_AUDIT_HEALTH':['concurrent_audit_burst_is_bounded_acknowledged_and_lossless','audit_batch_commit_and_lost_ack_retry_keep_raw_and_funnel_counts_idempotent'],
 'AUDIT_PROGRESS_DISCREPANCY':['scans_recent_decision_records_in_pages_and_skips_other_stages','concurrent_audit_burst_is_bounded_acknowledged_and_lossless'],
 'AUDIT_NEW_DROPS':['decision_audit_loss_watermark_is_idempotent_and_outside_funnel_populations'],
}

def compact_metrics(m):
    # Never truncate mid-JSON. Split long values into separate evidence fields.
    keys=list(m); selected={k:m[k] for k in keys[:12]}; s=json.dumps(selected,separators=(',',':'),ensure_ascii=True)
    if len(s)>650: return 'Metrics in report.json (too large for brief).'
    return s+(' [additional fields in report.json]' if len(keys)>12 else '')

def brief(report,mapping,root):
    groups=defaultdict(list)
    for r in report.get('results',[]):
        if r.get('status')!='PASS':groups[r['code']].append(r)
    lines=['# Diagnostic repair brief V5','Evidence: '+str(report.get('timestamp')),'Provisional thresholds; no application acceptance inferred.']
    rank=ranking(report)
    if rank:
        lines.append('\nScout ranking (logical reads/s; missing = unknown):')
        for w in rank[:12]:
            n=w['worker'].replace('sbe-system-strategy-scout-','');lines.append(f"{n}: reads/s={w.get('syscr_per_second','?')} throttle={w.get('throttled_period_fraction',w.get('throttled_fraction','?'))} memory%={w.get('memory_pct','?')}")
        if len(rank)>12:lines.append(f'{len(rank)-12} more in full report.')
    priority={'FAIL':0,'BLOCKED':1,'WARN':2,'UNKNOWN':3}
    for code,rs in sorted(groups.items(),key=lambda kv:(min(priority.get(r['status'],4) for r in kv[1]),kv[0])):
        r=min(rs,key=lambda r:priority.get(r['status'],4)); block=[f"\n{r['status']} {code} ({len(rs)}): {r['observed'][:200]}"]
        if r.get('metrics'):block.append(compact_metrics(r['metrics']))
        if code in mapping:
            bead,files,action=mapping[code];block.append(bead+' | '+action);block.extend('  '+f for f in files if (root/f).is_file())
        if code in TESTS:block.append('Existing Insights test filters: '+', '.join(TESTS[code]))
        if len('\n'.join(lines+block))>6500:lines.append('Additional findings in report.json.');break
        lines.extend(block)
    c=report.get('comparison',{})
    if c:
        lines.append('\nBaseline: '+str(c.get('baseline','unavailable')))
        for r in c.get('resources',[]):
            if 'insights' not in r.get('observed','') and 'auto-trader' not in r.get('observed',''):continue
            lines.append(service(r)+': '+compact_metrics(r.get('metrics',{})))
        for r in c.get('restarts',[]):
            if r.get('restart_delta') or r.get('status')=='REPLACED':lines.append('Restart evidence: '+json.dumps(r,separators=(',',':')))
    return '\n'.join(lines)+'\n'
