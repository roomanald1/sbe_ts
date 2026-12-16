"""Evidence-scoped SIM acceptance. No remediation, task closure or financial mutation."""
import argparse, datetime as dt, json, pathlib, re, subprocess, sys, tempfile, zipfile
from diagnose_v5 import load_report, num
from diagnose_resources import counters
HERE=pathlib.Path(__file__).resolve().parent
OUT=pathlib.Path('/mnt/c/Users/ronni/Downloads')
NAMES=['Audit persistence','Learning persistence','AutoTrader simplification','Communications and storage','Operational recovery','UI verification','Stability observation']

def evaluate(r):
    gates=[]; rows=r.get('results',[]); raw=r.get('raw',{}); before=raw.get('before',{}); after=raw.get('after',{})
    def gate(sim,key,status,detail,need):
        gates.append(dict(package=f'SIM-{sim:02}',gate=key,status=status,observed=detail,required=need))
    def evidence(sim,key,codes,need):
        found=[x for x in rows if x.get('code') in codes]; statuses={x.get('status') for x in found}
        status='FAIL' if 'FAIL' in statuses else 'BLOCKED' if 'BLOCKED' in statuses else 'UNVERIFIED'
        gate(sim,key,status,'; '.join(dict.fromkeys(str(x.get('observed',''))[:400] for x in found)) or 'No matching evidence',need)
    audit=[x for x in rows if x.get('code')=='AT_AUDIT_HEALTH']; a=audit[-1] if len(audit)==1 else {}; m=a.get('metrics',{})
    gate(0,'audit-health-point','FAIL' if a.get('status')=='FAIL' else 'PASS_SAMPLE' if a.get('status')=='PASS' else 'UNVERIFIED',str(a.get('observed','Audit status unavailable')),'Explicit writer health and latch status')
    gate(0,'audit-continuity','UNVERIFIED',f"Historical drop counter={m.get('audit_dropped_events')}; decision queue={m.get('decision_audit_queue_depth')}",'Same-epoch enqueue/commit/ack/loss deltas, bounded queues, representative load and continuity proof')
    def paired(n):
        x,y=before.get(n,{}),after.get(n,{}); elapsed=y.get('at',0)-x.get('at',0) if num(y.get('at')) and num(x.get('at')) else 0
        return x,y,elapsed if x.get('id') and x.get('id')==y.get('id') and elapsed>0 and not x.get('error') and not y.get('error') else 0
    n='sbe-system-insights-1'; x,y,t=paired(n)
    pct=[100*v['memory']/v['limit'] for v in (x,y) if num(v.get('memory')) and num(v.get('limit')) and v['limit']>0 and v['memory']>=0]
    gate(0,'insights-memory','FAIL' if t and len(pct)==2 and max(pct)>=80 else 'PASS_SAMPLE' if t and len(pct)==2 else 'UNVERIFIED',f'{[round(v,1) for v in pct]}% endpoint memory; {t:.1f}s valid interval','Proposed <80% at endpoints and sustained representative monitoring; no swap blocking')
    evidence(1,'learning-feedback',{'feedback_health'},'Exact outcome delivery, durable acknowledgement and delta equivalence; statistical readiness separate')
    gate(1,'learning-write-amplification','UNVERIFIED','No workload-normalised acceptance evidence','Same-workload persistence cost and exact durable state equivalence')
    gate(2,'autotrader-simplification','UNVERIFIED','Runtime health does not prove code or persistence equivalence','Targeted regression tests, exact state equivalence and measured write reduction')
    scouts=sorted(n for n in set(before)|set(after) if re.fullmatch(r'sbe-system-strategy-scout-.+-\d+',n)); strategies=sorted(n for n in set(before)|set(after) if re.fullmatch(r'sbe-system-strategy-live-.+-\d+',n))
    for label,names in [('scout',scouts),('strategy',strategies)]:
        valid=sum(bool(paired(n)[2]) for n in names)
        gate(3,label+'-coverage','UNVERIFIED',f'{len(names)} observed, {valid} stable sampled identities; expected 18','Authoritative expected roster and application health for all 18; presence is not health')
    metrics=[]
    for n in scouts:
        x,y,t=paired(n); rate=ratio=None
        if t:
            a1=counters(x.get('raw',{}).get('process_io','')); b1=counters(y.get('raw',{}).get('process_io',''))
            if 'syscr' in a1 and 'syscr' in b1 and b1['syscr']>=a1['syscr']:rate=(b1['syscr']-a1['syscr'])/t
            a1=x.get('cpu',{}); b1=y.get('cpu',{})
            if all(k in a1 and k in b1 for k in ('nr_periods','nr_throttled')):
                p=b1['nr_periods']-a1['nr_periods']; q=b1['nr_throttled']-a1['nr_throttled']
                if p>0 and 0<=q<=p:ratio=q/p
        metrics.append(dict(worker=n,seconds=t,logical_reads_s=rate,throttle_fraction=ratio,image=y.get('id','').split()[1] if len(y.get('id','').split())==5 else None))
    for key,threshold in [('logical_reads_s',1000),('throttle_fraction',.10)]:
        valid=[v for v in metrics if num(v[key])]; bad=[v for v in valid if v[key]>=threshold]
        # Idle workload is not established by the collector; exceedance is a warning, not final failure.
        gate(3,key,'WARN' if bad else 'PASS_SAMPLE' if len(valid)==18 and len(scouts)==18 else 'UNVERIFIED',f'{len(bad)}/{len(valid)} valid workers exceed proposed idle target {threshold}; '+', '.join(v['worker'].replace('sbe-system-strategy-scout-','') for v in sorted(bad,key=lambda v:-v[key])[:6]),'Representative idle workload confirmed; >=2 five-minute refresh periods, stable identities, exact SQL counts and queue age')
    gate(3,'communication-durability','UNVERIFIED','No exact paired lifecycle or checkpoint acceptance in resource report','Source identity, checkpoint continuity, delivery/ack evidence and no loss')
    gate(4,'entry-admission','FAIL' if m.get('entries_paused') is True or m.get('enabled') is False else 'PASS_SAMPLE' if m.get('entries_paused') is False and m.get('enabled') is True else 'UNVERIFIED',f"enabled={m.get('enabled')}, entries_paused={m.get('entries_paused')}",'Approved admission recovery and independent risk/financial gates')
    evidence(4,'financial-reconciliation',{'financial_health','financial_reconciliation'},'Authoritative same-epoch PM and exchange evidence, complete exact fills/fees/FX/cash reconciliation')
    evidence(4,'paper-lifecycle',{'trade_lifecycle'},'Exact paper entry, protection, exit, settlement and feedback evidence; controlled scenario distinguished from real performance')
    gate(4,'market-marks','UNVERIFIED','No authoritative open-position mark population in resource report','Fresh executable source-identified marks and protection coverage for every open position')
    gate(5,'ui','UNVERIFIED','No verified UI acceptance evidence','Final UI smoke and reconciled displayed values')
    gate(6,'24h-observation','UNVERIFIED','Short samples cannot establish stability','Continuous representative 24h observation after operational recovery, no unexplained gaps or losses')
    packages=[]
    for i,name in enumerate(NAMES):
        sim=f'SIM-{i:02}'; g=[x for x in gates if x['package']==sim]; statuses={x['status'] for x in g}
        packages.append(dict(package=sim,name=name,status=next((s for s in ('FAIL','BLOCKED','WARN','UNVERIFIED') if s in statuses),'UNVERIFIED'),gates=g))
    return dict(mode='acceptance',version='1.4.0',source_timestamp=r.get('timestamp'),scope='REPORT_SAMPLE_ONLY',status='NOT_ACCEPTED',packages=packages,scout_metrics=metrics,results=[dict(code=g['package']+'_'+g['gate'],status=g['status'],observed=g['observed']) for g in gates])

def render(d):
    lines=['# SIM operational acceptance — sample evidence only',f"Evidence timestamp: {d['source_timestamp']}; status: {d['status']}",'Proposed thresholds, not formal acceptance. PASS_SAMPLE is not sustained acceptance. No Beads changes.']
    for p in d['packages']:
        lines.append(f"\n{p['package']} {p['name']}: {p['status']}")
        for g in p['gates']:lines.append(f"  {g['status']} {g['gate']}: {g['observed']}\n    Required: {g['required']}")
    return '\n'.join(lines)+'\n'

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--current',type=pathlib.Path);p.add_argument('--seconds',type=int,default=30);p.add_argument('--out',type=pathlib.Path,default=OUT);a=p.parse_args()
    if not 5<=a.seconds<=300:p.error('seconds 5–300')
    a.out.mkdir(parents=True,exist_ok=True)
    source=a.current
    if source is None:
        # One bounded sample; no error/source investigations or repeated polling.
        from diagnose_orchestrator import child,load_health
        import time
        with tempfile.TemporaryDirectory(prefix='acceptance-health-',dir=a.out) as tmp:
            folder=pathlib.Path(tmp);state,e=child(folder,'health',[str(HERE/'diagnose.py'),'health-raw','--seconds',str(a.seconds)],time.monotonic()+a.seconds+120,a.seconds+120)
            if state['status']!='COMPLETED' or not e: print('BLOCKED: health collection',state);return 2
            r=load_health(e)
            # Preserve original health evidence including adapters in a separate archive.
            source=a.out/(e.name+'.zip')
            with zipfile.ZipFile(source,'x',zipfile.ZIP_DEFLATED) as z:
                for f in e.rglob('*'):
                    if f.is_file() and not f.is_symlink():z.write(f,f.relative_to(e))
    else:
        r=load_report(source)
        if not r.get('raw'):
            if source.is_dir():
                from diagnose_orchestrator import load_health
                r=load_health(source)
            elif source.suffix=='.zip':
                with zipfile.ZipFile(source) as z:
                    if 'resources.json' in z.namelist() and z.getinfo('resources.json').file_size<=32_000_000:
                        x,y=json.loads(z.read('resources.json'));r['raw']={'before':x,'after':y}
    d=evaluate(r);d['source']=str(source); text=render(d); folder=pathlib.Path(tempfile.mkdtemp(prefix='sbe-diagnose-acceptance-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S-')+'-',dir=a.out));(folder/'report.json').write_text(json.dumps(d,indent=2));(folder/'repair-brief.txt').write_text(text)
    with zipfile.ZipFile(folder.with_suffix('.zip'),'w',zipfile.ZIP_DEFLATED) as z:
        for f in folder.iterdir():z.write(f,f.name)
    print(text);print('Archive:',folder.with_suffix('.zip'));return 1
if __name__=='__main__':raise SystemExit(main())
