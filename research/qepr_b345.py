#!/usr/bin/env python3
"""Isolated B3–B5 audit and publication. Requires NumPy; no production writes."""
import argparse, hashlib, json, os, sqlite3, tempfile, time, uuid, fcntl, shutil
from pathlib import Path
import numpy as np
ROOT=Path.home()/'btc_backtest'; OUT=Path.home()/'qepr'; BASE=900000
TF={'15m':1,'30m':2,'1h':4,'2h':8,'4h':16,'12h':48,'1d':96}
def require(x,msg):
    if not x: raise ValueError(msg)
def sha(p):
    with p.open('rb') as f: return hashlib.file_digest(f,'sha256').hexdigest()
def key(x): return hashlib.sha256(json.dumps(x,sort_keys=True,separators=(',',':')).encode()).hexdigest()
def syncdir(p):
    fd=os.open(p,os.O_DIRECTORY); os.fsync(fd); os.close(fd)
def atomic(p,obj):
    with tempfile.NamedTemporaryFile(dir=p.parent,mode='w',delete=False) as f:
        tmp=Path(f.name); json.dump(obj,f,indent=2,allow_nan=False); f.flush(); os.fsync(f.fileno())
    os.replace(tmp,p); syncdir(p.parent)
def migrate(db):
    old=db.execute("SELECT sql FROM sqlite_master WHERE name='experiments'").fetchone()[0]
    if "'E5'" in old: return False
    require("'E0','E1','E2','E3'" in old,'Unexpected registry schema')
    require(not db.execute('pragma foreign_key_check').fetchall(),'Existing FK violations')
    require(not db.execute("SELECT name FROM sqlite_master WHERE tbl_name='experiments' AND type IN ('trigger','index') AND sql IS NOT NULL").fetchall(),'Custom registry indexes/triggers require manual migration')
    db.execute('pragma foreign_keys=off')
    try:
        db.execute('BEGIN IMMEDIATE')
        ddl=old.replace('CREATE TABLE experiments','CREATE TABLE experiments_new',1).replace("'E0','E1','E2','E3'","'E0','E1','E2','E3','E4','E5'")
        require('CREATE TABLE experiments_new' in ddl,'Unexpected DDL')
        db.execute(ddl); db.execute('INSERT INTO experiments_new SELECT * FROM experiments')
        require(db.execute('SELECT * FROM experiments EXCEPT SELECT * FROM experiments_new').fetchall()==[],'Migration mismatch')
        db.execute('DROP TABLE experiments'); db.execute('ALTER TABLE experiments_new RENAME TO experiments')
        require(not db.execute('pragma foreign_key_check').fetchall(),'Migration FK violation'); db.commit()
    except BaseException: db.rollback(); raise
    finally: db.execute('pragma foreign_keys=on')
    return True

def selftest():
    with tempfile.TemporaryDirectory() as d:
        p=Path(d); db=sqlite3.connect(p/'test.sqlite'); db.executescript("CREATE TABLE experiments(id TEXT PRIMARY KEY,evidence_class TEXT CHECK(evidence_class IN ('E0','E1','E2','E3'))); CREATE TABLE children(id TEXT REFERENCES experiments(id)); INSERT INTO experiments VALUES('a','E0'); INSERT INTO children VALUES('a');")
        require(migrate(db),'Migration'); db.execute("INSERT INTO experiments VALUES('b','E5')"); db.commit(); require(not migrate(db),'Idempotence'); require(db.execute('SELECT * FROM children').fetchall()==[('a',)],'Child preservation'); db.close()
        atomic(p/'published.json',{'version':1}); (p/'orphan.tmp').write_text('partial'); require(json.loads((p/'published.json').read_text())=={'version':1},'Interrupted staging'); atomic(p/'published.json',{'version':2}); require(json.loads((p/'published.json').read_text())=={'version':2},'Replacement'); require(key(['features','a'])!=key(['features','b']),'Invalidation'); require(key(['bars','a'])==key(['bars','a']),'Stable parent')
    print('SELF TEST PASS: migration, FK preservation, idempotence, staging isolation, replacement, cache keys')

def audit(a,meta,data):
    ts=data[:,0].astype('int64'); op,hi,lo,cl,vol,buy,flow=data[:,1:].T; n=len(ts); seg=np.r_[0,np.cumsum(np.diff(ts)!=BASE)]; idx=np.arange(n); sig=a['signal_idx']; entry=a['entry_idx']; valid=entry>=0; safe=np.maximum(entry,0); widths=np.array([TF[k] for k in sorted(TF,key=meta['timeframes'].get)])[a['timeframe']]; first=sig-widths+1
    require(np.all(first>=0) and np.all(sig<n),'Signal bounds'); require(np.all(ts[sig]+BASE==a['decision_ms']) and np.all(seg[first]==seg[sig]),'Signal alignment'); require(np.all(entry[valid]<n),'Entry bounds'); require(np.all(ts[safe[valid]]==a['decision_ms'][valid]) and np.all(seg[safe[valid]]==seg[sig[valid]]),'Entry alignment')
    checks=[]
    def eq(k,v):
        ok=np.isclose(a[k],v,rtol=1e-8,atol=1e-9,equal_nan=True); require(np.all(ok),f'{k}: {int((~ok).sum())} mismatches; first {np.flatnonzero(~ok)[:5]}'); checks.append(k)
    def lag(x,k):
        y=np.full(n,np.nan); good=seg[k:]==seg[:-k]; y[k:][good]=x[:-k][good]; return y
    def mean(x,w):
        # Independent sliding windows, evaluated in bounded chunks.
        y=np.full(n,np.nan); windows=np.lib.stride_tricks.sliding_window_view(x,w)
        for start in range(0,len(windows),8192):
            z=windows[start:start+8192]; y[start+w-1:start+w-1+len(z)]=z.mean(axis=1)
        y[w-1:][seg[w-1:]!=seg[:n-w+1]]=np.nan; return y
    def wilder(x,w):
        y=np.full(n,np.nan); count=0; total=0.; state=np.nan
        for i,v in enumerate(x):
            if i==0 or seg[i]!=seg[i-1] or not np.isfinite(v): count=0; total=0.; state=np.nan
            if not np.isfinite(v): continue
            if count<w:
                total+=v; count+=1
                if count==w: state=total/w
            else: state+=(v-state)/w
            y[i]=state
        return y
    with np.errstate(divide='ignore',invalid='ignore'):
        for label,k in {'1h':4,'4h':16,'24h':96,'7d':672,'30d':2880}.items(): eq('return_'+label,(cl/lag(cl,k)-1)[sig])
        for w in (20,50,200):
            sma=mean(cl,w); eq(f'sma{w}_distance',(cl/sma-1)[sig]); eq(f'sma{w}_slope',(sma/lag(sma,4)-1)[sig])
        prev=lag(cl,1); delta=cl-prev; tr=np.maximum.reduce([hi-lo,abs(hi-prev),abs(lo-prev)]); eq('atr14_pct',(wilder(tr,14)/cl)[sig]); gain=wilder(np.maximum(delta,0),14); loss=wilder(np.maximum(-delta,0),14); eq('rsi14',np.where(gain+loss>0,100*gain/(gain+loss),np.where(gain+loss==0,50,np.nan))[sig]); pv=lag(mean(vol,96),1); eq('relative_volume',np.where(pv>0,vol/pv,np.nan)[sig]); lr=np.log(cl/prev); eq('volatility_24h',np.sqrt(np.maximum(mean(lr**2,96)-mean(lr,96)**2,0))[sig]); eq('signed_flow',flow[sig])
        high=np.empty(len(sig)); low=high.copy()
        for w in TF.values():
            mask=widths==w; high[mask]=np.lib.stride_tricks.sliding_window_view(hi,w).max(axis=1)[first[mask]]; low[mask]=np.lib.stride_tricks.sliding_window_view(lo,w).min(axis=1)[first[mask]]
        o=op[first]; c=cl[sig]; r=high-low
        for k,v in [('candle_open',o),('candle_close',c),('candle_high',high),('candle_low',low),('body_ratio',np.where(r>0,abs(c-o)/r,np.nan)),('upper_wick_ratio',np.where(r>0,(high-np.maximum(o,c))/r,np.nan)),('lower_wick_ratio',np.where(r>0,(np.minimum(o,c)-low)/r,np.nan)),('close_location',np.where(r>0,(c-low)/r,np.nan))]: eq(k,v)
        eq('entry_raw',np.where(valid,op[safe],np.nan)); eq('pattern_age_bars',(a['decision_ms']-a['anchor_ms'])/(widths*BASE)); eq('hour_utc',a['decision_ms']//3600000%24); eq('weekday',(a['decision_ms']//86400000+3)%7)
        # Re-extract geometry from source events, not feature arrays.
        j=0; native={k:np.full(len(sig),np.nan) for k in ('native_stop','native_target','native_boundary','detector_signed_flow','detector_volume','confirmation_delay_bars')}; expiry=np.full(len(sig),-1,dtype='int64')
        for tf,w in TF.items():
            with (ROOT/f'v132_readiness/events_{tf}.jsonl').open() as f:
                for line in f:
                    e=json.loads(line); b=e['assessment']; require((a['detector'][j],a['timeframe'][j],a['direction'][j],a['decision_ms'][j],a['anchor_ms'][j])==(meta['detectors'][e['detector_id']],meta['timeframes'][tf],meta['directions'][e['direction']],e['decision_time_ms'],e['anchor_ms']),'Event key mismatch')
                    vals=[b.get('sweep_extreme' if e['detector_id']=='REV-SFP:v1' else 'invalidation_level'),b.get('target_level'),b.get('boundary_level'),e.get('decision_signed_flow'),e.get('decision_volume')]; confirmed=b.get('confirmed_at_ms'); detected=b.get('detected_at_ms'); vals.append((confirmed-detected)/(w*BASE) if confirmed is not None and detected is not None else None)
                    for k,v in zip(native,vals): native[k][j]=float(v) if v is not None and np.isfinite(float(v)) else np.nan
                    if b.get('expiry_at_ms') is not None: expiry[j]=b['expiry_at_ms']
                    j+=1
            print('Geometry',tf,j,flush=True)
        require(j==len(sig),'Geometry census')
        for k,v in native.items(): eq(k,v)
        eq('expiry_ms',expiry); price=a['entry_raw']; d=a['direction']; stop=native['native_stop']; target=native['native_target']; risk=d*(price-stop); reward=d*(target-price); risk=np.where(valid&(d!=0)&(stop>0)&(risk>0),risk/price,np.nan); reward=np.where(valid&(d!=0)&(target>0)&(reward>0),reward/price,np.nan); eq('risk_pct',risk); eq('reward_pct',reward); eq('reward_risk',reward/risk)
    return checks

def main():
    parser=argparse.ArgumentParser(); parser.add_argument('--self-test',action='store_true'); args=parser.parse_args(); selftest()
    if args.self_test:return
    for d in ('registry','datasets','reports','staging'): (OUT/d).mkdir(parents=True,exist_ok=True)
    lock=(OUT/'registry/lock').open('a'); fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
    paths=[ROOT/'v132_btcusdt_15m.csv',ROOT/'v135_results/features.npz',ROOT/'v135_results/metadata.json',ROOT/'v135_features.py']+[ROOT/f'v132_readiness/events_{tf}.jsonl' for tf in TF]; hashes={str(p):sha(p) for p in paths}; source=sha(Path(__file__)); identity=key([hashes,source,np.__version__]); dest=OUT/'datasets'/('b345-'+identity); report=OUT/'reports'/('b345-'+identity+'.json')
    db=sqlite3.connect(OUT/'registry/experiments.sqlite'); db.execute('pragma foreign_keys=on'); require(db.execute('pragma integrity_check').fetchone()[0]=='ok','Registry integrity'); backup=OUT/'registry'/('backup-'+uuid.uuid4().hex+'.sqlite'); b=sqlite3.connect(backup); db.backup(b); b.close(); migrated=migrate(db)
    if dest.exists():
        manifest=json.loads((dest/'manifest.json').read_text()); require(manifest['identity']==identity,'Cache identity'); require(all(sha(dest/k)==v for k,v in manifest['outputs'].items()),'Cached output corruption'); print('Verified cached dataset',flush=True)
    else:
        meta=json.loads(paths[2].read_text()); a=dict(np.load(paths[1],allow_pickle=False)); require(set(a)==set(meta['columns']) and all(v.shape==(955069,) for v in a.values()),'Feature schema'); checks=audit(a,meta,np.genfromtxt(paths[0],delimiter=',',skip_header=1)); print('Validated columns:',len(checks),flush=True)
        entry_only={'entry_idx','entry_raw','risk_pct','reward_pct','reward_risk'}; keys={'detector','timeframe','direction','decision_ms','anchor_ms','signal_idx','segment'}; decision=set(a)-entry_only-keys; stage=Path(tempfile.mkdtemp(prefix='b345-',dir=OUT/'staging')); rows=np.arange(955069,dtype='int64')
        for name,cols in [('decision',decision|keys),('entry',entry_only)]:
            with (stage/(name+'.npz')).open('wb') as f: np.savez_compressed(f,row_id=rows,**{k:a[k] for k in sorted(cols)}); f.flush(); os.fsync(f.fileno())
        require(hashes=={str(p):sha(p) for p in paths},'Inputs changed'); manifest={'identity':identity,'inputs':hashes,'source_hash':source,'rows':len(rows),'checks':checks,'decision_columns':sorted(decision),'key_columns':sorted(keys),'entry_columns':sorted(entry_only),'outputs':{k:sha(stage/k) for k in ('decision.npz','entry.npz')},'metadata':meta,'limitations':['Legacy row IDs scoped to this dataset; not canonical production identities','Native geometry and expiry require detector prefix invariance before causal certification','No strategy outcomes or eligibility certification']}; atomic(stage/'manifest.json',manifest); os.rename(stage,dest); syncdir(dest.parent)
    eid=uuid.uuid4().hex; now=time.time_ns()//1000000
    with db:
        db.execute('INSERT INTO experiments VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)',(eid,None,'QEPR-00','B345 indicator and typed adapter audit',identity,source,key(hashes),0,'completed','E0',now,now,'insufficient','Historical integrity only'))
        for name,h in manifest['outputs'].items():
            p=dest/name; aid=key([identity,name,h]); db.execute('INSERT OR IGNORE INTO artifacts VALUES(?,?,?,?,?,?,?,?)',(aid,'b345_'+name,1,h,str(p),p.stat().st_size,manifest['rows'],'validated_legacy')); db.execute('INSERT INTO experiment_artifacts VALUES(?,?)',(eid,aid))
        db.execute('INSERT INTO checkpoints VALUES(?,?,?,?,?,?,?)',(eid,'B345','all',identity,key(manifest['outputs']),'completed',now))
    result={'status':'completed','evidence_class':'E0','experiment_id':eid,'identity':identity,'registry_migrated':migrated,'registry_backup':str(backup),'dataset':str(dest),'rows':manifest['rows'],'validated_columns':manifest['checks'],'remaining':['Detector prefix invariance','Generic dependency graph and actual process-kill recovery tests','Corrected matched controls','Portfolio contracts','Production reuse assessment']}; atomic(report,result); print(json.dumps(result,indent=2)); db.close()
if __name__=='__main__':main()
