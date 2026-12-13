#!/usr/bin/env python3
"""Read-only legacy audit; publishes isolated QEPR-B2 evidence, not acceptance."""
import json, csv, hashlib, os, tempfile, fcntl, collections, time
from pathlib import Path
import numpy as np
ROOT=Path.home()/ 'btc_backtest'; OUT=Path.home()/ 'qepr'; BASE=900000
TF={'15m':1,'30m':2,'1h':4,'2h':8,'4h':16,'12h':48,'1d':96}
def check(ok,msg):
    if not ok: raise ValueError(msg)
def sha(p):
    with p.open('rb') as f: return hashlib.file_digest(f,'sha256').hexdigest()
def publish(p,obj):
    p.parent.mkdir(parents=True,exist_ok=True)
    with tempfile.NamedTemporaryFile(mode='w',dir=p.parent,delete=False) as f:
        tmp=Path(f.name); json.dump(obj,f,sort_keys=True,indent=2,allow_nan=False); f.flush(); os.fsync(f.fileno())
    os.replace(tmp,p)
    fd=os.open(p.parent,os.O_DIRECTORY); os.fsync(fd); os.close(fd)
def main():
    started=time.monotonic(); (OUT/'registry').mkdir(parents=True,exist_ok=True)
    lock=(OUT/'registry/lock').open('a'); fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
    paths=[ROOT/'v132_btcusdt_15m.csv',ROOT/'v135_results/features.npz',ROOT/'v135_results/metadata.json',ROOT/'v135_features.py']+[ROOT/f'v132_readiness/events_{tf}{ext}' for tf in TF for ext in ('.jsonl','.summary.json')]
    hashes={str(p):sha(p) for p in paths}; identity=hashlib.sha256(json.dumps([hashes,sha(Path(__file__)),np.__version__],sort_keys=True).encode()).hexdigest()
    report=OUT/'reports'/f'b2-{identity}.json'
    if report.exists(): print(report.read_text()); return
    meta=json.loads(paths[2].read_text()); n=meta['counts']['events']; check(n==955069,'event baseline')
    with np.load(paths[1],allow_pickle=False) as z: a={k:z[k] for k in z.files}
    check(set(a)==set(meta['columns']),'column inventory'); check(all(v.shape==(n,) for v in a.values()),'array shape')
    data=np.genfromtxt(paths[0],delimiter=',',skip_header=1); ts=data[:,0].astype('int64'); op,hi,lo,cl,vol,buy,flow=data[:,1:].T
    check(len(ts)==280906 and np.all(np.diff(ts)>0),'candle baseline'); seg=np.r_[0,np.cumsum(np.diff(ts)!=BASE)]
    def equal(k,v):
        check(np.allclose(a[k],v,rtol=1e-9,atol=1e-10,equal_nan=True),f'feature mismatch: {k}')
    cursor=0; counts={}; ids=set(); duplicate=0
    for tf,bars in TF.items():
        start=cursor; census=collections.Counter()
        with (ROOT/f'v132_readiness/events_{tf}.jsonl').open() as f:
            for line in f:
                e=json.loads(line); j=cursor; cursor+=1; d=e['decision_time_ms']; anchor=e['anchor_ms']; ass=e['assessment']
                check(j<n and e['timeframe']==tf and e['symbol']=='BTCUSDT' and e['interval_ms']==bars*BASE,'event contract')
                check(anchor<d and all(ass.get(k) is None or ass[k]<d for k in ('confirmed_at_ms','detected_at_ms','observed_at_ms')),'event chronology')
                check((a['detector'][j],a['timeframe'][j],a['direction'][j],a['decision_ms'][j],a['anchor_ms'][j])==(meta['detectors'][e['detector_id']],meta['timeframes'][tf],meta['directions'][e['direction']],d,anchor),f'event alignment row {j}')
                eid=e['event_id']; duplicate+=eid in ids; ids.add(eid); census[(e['detector_id'],e['direction'].lower())]+=1
        summary=json.loads((ROOT/f'v132_readiness/events_{tf}.summary.json').read_text()); check(cursor-start==summary['exported'],f'{tf} exported count')
        for det,stats in summary['detectors'].items():
            for direction in ('bullish','bearish','neutral'): check(census[det,direction]==stats[direction],f'{tf} {det} {direction} census')
        counts[tf]=cursor-start; print(tf,counts[tf],flush=True)
    check(cursor==n,'total events'); check(duplicate==0,'duplicate event IDs')
    decision=a['decision_ms']; widths=np.array([TF[k] for k in sorted(TF,key=meta['timeframes'].get)])[a['timeframe']]; entry=np.searchsorted(ts,decision); sig=entry-1; first=sig-widths+1
    check(np.all(first>=0) and np.all(sig<len(ts)),'signal bounds'); check(np.all(ts[sig]+BASE==decision) and np.all(ts[first]==decision-widths*BASE) and np.all(seg[first]==seg[sig]),'closed contiguous signal candles')
    safe=np.minimum(entry,len(ts)-1); valid=(entry<len(ts))&(ts[safe]==decision)&(seg[safe]==seg[sig]); equal('entry_idx',np.where(valid,entry,-1)); equal('signal_idx',sig); equal('segment',seg[sig]); equal('entry_raw',np.where(valid,op[safe],np.nan)); equal('candle_open',op[first]); equal('candle_close',cl[sig]); equal('decision_close',cl[sig]); equal('signed_flow',flow[sig]); check(int((~valid).sum())==meta['counts']['missing_entry'],'missing entry count')
    for label,k in {'1h':4,'4h':16,'24h':96,'7d':672,'30d':2880}.items():
        prev=np.maximum(sig-k,0); ok=(sig>=k)&(seg[prev]==seg[sig]); equal('return_'+label,np.where(ok,cl[sig]/cl[prev]-1,np.nan))
    direction=a['direction']; price=a['entry_raw']; stop=a['native_stop']; target=a['native_target']; risk=direction*(price-stop); reward=direction*(target-price)
    with np.errstate(invalid='ignore',divide='ignore'):
        risk=np.where(valid&(direction!=0)&(stop>0)&(risk>0),risk/price,np.nan); reward=np.where(valid&(direction!=0)&(target>0)&(reward>0),reward/price,np.nan); rr=reward/risk
    for k,v in [('risk_pct',risk),('reward_pct',reward),('reward_risk',rr)]: equal(k,v)
    check(hashes=={str(p):sha(p) for p in paths},'inputs changed during audit')
    result={'status':'completed','evidence_class':'E0','identity':identity,'input_hashes':hashes,'events':cursor,'timeframe_counts':counts,'duplicate_event_ids':duplicate,'missing_entry':int((~valid).sum()),'feature_columns':len(a),'entry_only_columns':['entry_idx','entry_raw','risk_pct','reward_pct','reward_risk'],'elapsed_seconds':time.monotonic()-started,'remaining':['Full indicator and detector geometry recomputation','Detector prefix invariance','Typed adapter publication','Registry migration and integration','Generic cache dependency and crash recovery tests','Corrected matched controls','Portfolio contracts']}
    publish(report,result); print(json.dumps(result,indent=2)); print('B2 ALIGNMENT AUDIT COMPLETE; QEPR-B NOT ACCEPTED')
if __name__=='__main__': main()
