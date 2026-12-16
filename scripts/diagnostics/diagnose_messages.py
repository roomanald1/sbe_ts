#!/usr/bin/env python3
"""Bounded message timing. Only explicit, paired observations establish a boundary interval."""
import argparse, collections, concurrent.futures, datetime as dt, hashlib, json, math, pathlib, re, tempfile, zipfile
import diagnose_v12 as logs
OUT=logs.OUT
SCHEMA='sbe.message.v1'
PHASES=('send','receive','enqueue','dequeue','process_start','process_end','commit','ack')
PAIRS=(('send','receive','delivery'),('enqueue','dequeue','queue'),('process_start','process_end','processing'),('send','ack','acknowledgement'),('receive','commit','receive_to_commit'))
MAX_EVENTS=20000
CONTRACT={'schema':SCHEMA,'required':['message_id','attempt_id','boundary','phase','service','process_epoch','monotonic_ns','wall_time_ns','clock_domain','clock_uncertainty_ns'],'optional':['trace_id','parent_message_id','decision_id','order_id','assignment_id','fill_id','position_id','outcome','payload_bytes','source_event_time_ns'],'phase_values':PHASES,'rules':['Use same message_id and attempt_id on both sides; retries have distinct attempt IDs.','boundary is the stable operation/channel name; service is the emitting service.','process_epoch must change on process restart. monotonic_ns is process-local.','clock_domain identifies a verified shared wall-clock basis; uncertainty is a conservative bound in ns. Unknown clock calibration means clock_domain=null and clock_uncertainty_ns=null.','Emit actual send/receive/enqueue/dequeue/process/commit/ack observations, not inferred timestamps. Commit must follow durable completion.','Do not log payloads, credentials or full financial records. Use bounded sampled traces or a bounded in-memory event buffer; expose sampling coverage.','Pair observations only when identities and attempts match. Unobserved stages are unknown, not lost.']}
def validstr(x):return isinstance(x,str) and 0<len(x)<=200

def number(x):return type(x) is int and x>=0

def hashed(x):return hashlib.sha256(x.encode()).hexdigest()[:24]

def parse(line,container):
    line=logs.ANSI.sub('',line).strip();m=logs.STAMP.match(line)
    if m:line=line[m.end():]
    try:j=json.loads(line)
    except (ValueError,TypeError):return None
    if not isinstance(j,dict):return None
    f=j.get('fields',{});d={**j,**f} if isinstance(f,dict) else j
    if d.get('schema')!=SCHEMA:return None
    if not all(validstr(d.get(k)) for k in ('message_id','attempt_id','boundary','service','process_epoch')) or d.get('phase') not in PHASES or not number(d.get('monotonic_ns')):return {'invalid':True}
    # Keep only contract fields; pseudonymise identities consistently across services.
    e={k:d.get(k) for k in CONTRACT['required']+CONTRACT['optional'] if k in d}
    for k in ('message_id','attempt_id','trace_id','parent_message_id','decision_id','order_id','assignment_id','fill_id','position_id','process_epoch'):
        if k in e:e[k]=hashed(e[k]) if validstr(e[k]) else None
    for k in ('wall_time_ns','clock_uncertainty_ns','payload_bytes','source_event_time_ns'):
        if not number(e.get(k)):e[k]=None
    for k in ('clock_domain','outcome'):
        if not validstr(e.get(k)):e[k]=None
    e['container']=container
    return e

def interval(a,b):
    if a['service']==b['service'] and a['container']==b['container'] and a['process_epoch']==b['process_epoch']:
        diff=b['monotonic_ns']-a['monotonic_ns'];basis='same_process_monotonic';unc=0
    elif a.get('clock_domain') and a['clock_domain']==b.get('clock_domain') and all(number(x.get(k)) for x in (a,b) for k in ('wall_time_ns','clock_uncertainty_ns')):
        diff=b['wall_time_ns']-a['wall_time_ns'];unc=a['clock_uncertainty_ns']+b['clock_uncertainty_ns'];basis='declared_shared_clock'
    else:return {'status':'UNKNOWN_CLOCK'}
    if diff<0:return {'status':'CLOCK_OR_ORDER_CONFLICT','delta_ns':diff}
    return {'status':'MEASURED','basis':basis,'ms':diff/1e6,'uncertainty_ms':unc/1e6}

def percentile(xs,q):return sorted(xs)[max(0,math.ceil(len(xs)*q)-1)] if xs else None

def analyse(events):
    grouped=collections.defaultdict(list);traces=collections.defaultdict(set); parents=collections.defaultdict(set)
    for e in events:
        grouped[(e['boundary'],e['message_id'],e['attempt_id'])].append(e)
        if e.get('trace_id'):traces[e['trace_id']].add(e['message_id'])
        if e.get('parent_message_id'):parents[e['message_id']].add(e['parent_message_id'])
    rows=[];summary=collections.defaultdict(lambda:{'observed_attempts':0,'phase_counts':collections.Counter(),'intervals':collections.defaultdict(list),'unknown':collections.Counter(),'unpaired':collections.Counter(),'outcomes':collections.Counter()})
    for (boundary,msg,attempt),es in grouped.items():
        phases=collections.defaultdict(list);s=summary[boundary];s['observed_attempts']+=1
        for e in es:phases[e['phase']].append(e);s['phase_counts'][e['phase']]+=1
        for e in es:
            if e.get('outcome'):s['outcomes'][e['outcome']]+=1
        for x,y,label in PAIRS:
            if not phases[x] and not phases[y]:continue
            if len(phases[x])!=1 or len(phases[y])!=1:
                state='AMBIGUOUS' if len(phases[x])>1 or len(phases[y])>1 else 'UNPAIRED'
                s['unpaired'][label+':'+state]+=1;continue
            a,b=phases[x][0],phases[y][0];r=interval(a,b)
            if r['status']=='MEASURED':s['intervals'][(label,a['service'],b['service'],r['basis'])].append(r)
            else:s['unknown'][label+':'+r['status']]+=1
            rows.append({'boundary':boundary,'message_id':msg,'attempt_id':attempt,'interval':label,'from':a['service'],'to':b['service'],**r})
    boundaries=[]
    for b,s in sorted(summary.items()):
        stats=[]
        for (label,src,dst,basis),rs in sorted(s.pop('intervals').items()):
            xs=[r['ms'] for r in rs];stats.append({'interval':label,'from':src,'to':dst,'basis':basis,'n':len(xs),'p50_ms':percentile(xs,.5),'p95_ms':percentile(xs,.95),'p99_ms':percentile(xs,.99),'max_ms':max(xs),'max_uncertainty_ms':max(r['uncertainty_ms'] for r in rs)})
        boundaries.append({'boundary':b,**s,'timing':stats})
    return {'boundaries':boundaries,'pairs':rows,'trace_membership':{k:sorted(v) for k,v in traces.items()},'parent_links':{k:sorted(v) for k,v in parents.items()}}

def collect(c,since,tail):
    before=logs.identity(c);r=logs.command(['docker','logs','--timestamps','--since',since,'--tail',str(tail),c],limit=2_000_000,timeout=20);after=logs.identity(c);lines=r.pop('text').splitlines();stable=bool(before and before==after);events=[];bad=0
    if r['ok'] and stable:
        for l in lines:
            e=parse(l,c)
            if e and e.get('invalid'):bad+=1
            elif e:events.append(e)
    return {'container':c,'identity_stable':stable,'identity_before':before,'identity_after':after,'coverage':{**r,'lines':len(lines),'possibly_tail_limited':len(lines)>=tail,'invalid_contract_events':bad},'events':events}

def read_report(p):
    if p.is_dir():p=p/'report.json'
    if p.suffix=='.zip':
        with zipfile.ZipFile(p) as z:
            if z.getinfo('report.json').file_size>32_000_000:raise ValueError('report exceeds limit')
            return json.loads(z.read('report.json'))
    if p.stat().st_size>32_000_000:raise ValueError('report exceeds limit')
    return json.loads(p.read_text())

def historical(d):
    import diagnose_v13
    return diagnose_v13.observed_intervals(d.get('correlations',[]))

def render(d):
    lines=['# Message timing — explicit observations only','Missing observations are UNKNOWN, not lost. Percentiles describe observed pairs only; no throughput or completeness inferred.','Status: '+d['status'],f"Valid structured events: {d['event_count']}; historical shared-ID log gaps: {len(d['historical_log_gaps'])}"]
    for b in d['boundaries'][:30]:
        lines.append(f"\n{b['boundary']}: {b['observed_attempts']} observed attempts; unpaired={dict(b['unpaired'])}; unknown={dict(b['unknown'])}")
        for t in b['timing'][:12]:lines.append(f"  {t['interval']} {t['from']} -> {t['to']} n={t['n']} p50={t['p50_ms']:.3f}ms p95={t['p95_ms']:.3f}ms p99={t['p99_ms']:.3f}ms uncertainty<={t['max_uncertainty_ms']:.3f}ms ({t['basis']})")
    for g in d['historical_log_gaps'][:10]:lines.append(f"Historical shared-ID log gap: {g['from']} -> {g['to']} {g['observed_gap_ms']:.3f}ms (not delivery timing)")
    if not any(b['timing'] for b in d['boundaries']):lines.append('No measured boundary timing available. Instrument explicit message phases using counter-contract.json; do not infer transport latency from error timestamps.')
    lines.append('Instrumentation locations: consult instrumentation-plan.txt. Coverage and full evidence: report.json.')
    return '\n'.join(lines)[:12000]+'\n'

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--current',type=pathlib.Path);p.add_argument('--container',action='append',default=[]);p.add_argument('--since',default='15m');p.add_argument('--tail',type=int,default=2000);p.add_argument('--out',type=pathlib.Path,default=OUT);a=p.parse_args()
    if not 1<=a.tail<=10000:p.error('tail 1–10000')
    if a.current and a.container:p.error('choose offline report or live containers')
    samples=[];old={};coverage=[]
    if a.current:old=read_report(a.current);events=old.get('message_events',[]) if old.get('message_schema')==SCHEMA else [];events=[e for e in events if isinstance(e,dict) and all(k in e for k in ('boundary','message_id','attempt_id','phase','service','container','process_epoch','monotonic_ns'))];coverage=old.get('coverage',[])
    else:
        containers=a.container
        if not containers:
            r=logs.command(['docker','ps','--format','{{.Names}}'],20000);containers=[c for c in r['text'].splitlines() if c.startswith('sbe-system-')] if r['ok'] else []
        print('[MESSAGES] collecting bounded logs from',len(containers),'containers',flush=True)
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:samples=list(pool.map(lambda c:collect(c,a.since,a.tail),containers[:64]))
        events=[e for s in samples for e in s.pop('events')];coverage=samples
    capped=len(events)>MAX_EVENTS;events=events[:MAX_EVENTS];d={'version':'1.2.0','mode':'messages','message_schema':SCHEMA,'time':dt.datetime.now(dt.timezone.utc).isoformat(),'status':'OBSERVATIONS_AVAILABLE' if events else 'INSTRUMENTATION_REQUIRED','event_count':len(events),'events_capped':capped,'coverage':coverage,'historical_log_gaps':historical(old),'message_events':events,**analyse(events)}
    a.out.mkdir(parents=True,exist_ok=True);folder=pathlib.Path(tempfile.mkdtemp(prefix='sbe-diagnose-messages-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S-'),dir=a.out));(folder/'report.json').write_text(json.dumps(d,indent=2));(folder/'counter-contract.json').write_text(json.dumps(CONTRACT,indent=2));(folder/'repair-brief.txt').write_text(render(d));(folder/'instrumentation-plan.txt').write_text(PLAN);z=folder.with_suffix('.zip')
    with zipfile.ZipFile(z,'w',zipfile.ZIP_DEFLATED) as f:
        for q in folder.iterdir():f.write(q,q.name)
    print(render(d));print('Archive:',z);return 0 if events and any(b['timing'] for b in d['boundaries']) else 1

PLAN='''# Candidate instrumentation boundaries (verify current source and actual transport before editing)
Feed Handler -> Insights: market-event ingest and publish; preserve source event ID and event time.
Insights -> Strategy: signal publication and worker reception; preserve causal signal identity.
Strategy -> AutoTrader: live_worker.rs report_decision / scout_work.rs request_live_strategy_socket -> auto_trader/api/http_routes.rs receive_strategy_decision; report actual request attempt, rejection and acknowledgement.
AutoTrader -> Insights audit: api/http_routes.rs spawn_decision_audit_worker -> signal_store_database.rs send_audit_write; distinguish batch attempts, durable commit, and ack; do not count retries as unique commits.
AutoTrader -> Paper Exchange -> Position Management: instrument order submit, fill, durable registration and protection with exact existing order/fill identities; verify real call path first.
Position Management / AutoTrader -> Learning: outcome and feedback outbox delivery, validation and durable receipt. Preserve outcome identity.
Use explicit parent_message_id for causal relationships, not symbol/time similarity. Reuse existing instrumentation; no per-tick unbounded logs. Collect a bounded sample with known sampling policy. Monotonic timing is only comparable within the same process epoch; cross-service wall-clock differences need a verified clock-domain and uncertainty bound. No payload logging or financial writes.
'''
if __name__=='__main__':raise SystemExit(main())
