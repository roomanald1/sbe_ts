#!/usr/bin/env python3
"""Isolated QEPR-B foundation. Python 3.10+, standard library only."""
import argparse, csv, hashlib, json, math, os, sqlite3, tarfile, time, uuid, tempfile, platform, sys, fcntl, zipfile, struct
from pathlib import Path

def digest(p):
    h=hashlib.sha256()
    with p.open('rb') as f:
        for b in iter(lambda:f.read(1024*1024),b''): h.update(b)
    return h.hexdigest()
def key(x): return hashlib.sha256(json.dumps(x,sort_keys=True,separators=(',',':'),allow_nan=False).encode()).hexdigest()
def atomic(p,x):
    p.parent.mkdir(parents=True,exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=p.parent,delete=False,mode='w') as f:
        tmp=Path(f.name); json.dump(x,f,indent=2,sort_keys=True,allow_nan=False); f.flush(); os.fsync(f.fileno())
    os.replace(tmp,p)
    fd=os.open(p.parent,os.O_DIRECTORY); os.fsync(fd); os.close(fd)
def require(ok,msg):
    if not ok: raise ValueError(msg)
def manifest(path,base):
    out={}
    for line in path.read_text().splitlines():
        h,n=line.split(maxsplit=1); n=n.lstrip('*'); p=(base/n).resolve()
        require(p.is_relative_to(base.resolve()),f'Unsafe manifest path: {n}')
        require(p.is_file(),f'Missing: {p}'); require(digest(p)==h,f'Checksum mismatch: {p}')
        out[str(p)]=h
    return out
DDL='''
CREATE TABLE IF NOT EXISTS experiments(id TEXT PRIMARY KEY,parent_id TEXT REFERENCES experiments(id),package TEXT,hypothesis TEXT,config_hash TEXT,source_hash TEXT,dataset_manifest_hash TEXT,seed INTEGER,status TEXT,evidence_class TEXT CHECK(evidence_class IN ('E0','E1','E2','E3')),created_ms INTEGER,finished_ms INTEGER,decision TEXT,limitations TEXT);
CREATE TABLE IF NOT EXISTS artifacts(id TEXT PRIMARY KEY,logical_type TEXT,schema_version INTEGER,content_hash TEXT,path TEXT,byte_count INTEGER,row_count INTEGER,validation_status TEXT);
CREATE TABLE IF NOT EXISTS dependencies(child TEXT REFERENCES artifacts(id),parent TEXT REFERENCES artifacts(id),role TEXT,PRIMARY KEY(child,parent,role));
CREATE TABLE IF NOT EXISTS experiment_artifacts(experiment_id TEXT REFERENCES experiments(id),artifact_id TEXT REFERENCES artifacts(id),PRIMARY KEY(experiment_id,artifact_id));
CREATE TABLE IF NOT EXISTS checkpoints(experiment_id TEXT REFERENCES experiments(id),stage TEXT,shard_id TEXT,input_hash TEXT,output_hash TEXT,status TEXT,updated_ms INTEGER,PRIMARY KEY(experiment_id,stage,shard_id));
CREATE TABLE IF NOT EXISTS trials(experiment_id TEXT REFERENCES experiments(id),trial_id TEXT,strategy_id TEXT,fold_id TEXT,status TEXT,reason TEXT,result_ref TEXT,PRIMARY KEY(experiment_id,trial_id));
CREATE TABLE IF NOT EXISTS decisions(experiment_id TEXT REFERENCES experiments(id),gate_id TEXT,protocol_version TEXT,outcome TEXT,evidence_refs TEXT,reason TEXT,PRIMARY KEY(experiment_id,gate_id));
'''
def now(): return time.time_ns()//1000000
def inspect_csv(p,kind):
    count=0; gaps=[]; prev=None
    with p.open(newline='') as f:
        r=csv.DictReader(f); fields=r.fieldnames or []; require(len(fields)==len(set(fields)) and fields,'Invalid header')
        required={'bars':'open_time_ms open high low close volume taker_buy_volume signed_flow','trades':'strategy_id entry_idx exit_idx entry_ms exit_ms net_return','paired':'strategy_id mode entry_idx entry_ms actual_return control_return uplift control_entries control_returns'}.get(kind,'').split()
        require(set(required)<=set(fields),f'{p}: missing fields {set(required)-set(fields)}')
        for row in r:
            count+=1; require(None not in row and all(v is not None for v in row.values()),f'Ragged row {count}')
            if kind=='bars':
                t=int(row['open_time_ms']); o,h,l,c,v,b=map(float,[row[k] for k in ['open','high','low','close','volume','taker_buy_volume']]); require(all(map(math.isfinite,[o,h,l,c,v,b])) and 0<l<=min(o,c)<=max(o,c)<=h and 0<=b<=v,'Invalid OHLCV')
                require(t%900000==0 and (prev is None or t>prev),'Invalid timestamp')
                if prev is not None and t-prev>900000: gaps.append({'start_ms':prev+900000,'end_ms':t,'missing_count':(t-prev)//900000-1})
                if v: require(math.isfinite(float(row['signed_flow'])) and abs(float(row['signed_flow'])-(2*b-v)/v)<=1e-10,'Invalid flow')
                else: require(row['signed_flow'].strip()=='','Zero volume flow must be blank')
                prev=t
            elif kind=='trades':
                require(int(row['exit_ms'])>=int(row['entry_ms']) and int(row['exit_idx'])>=int(row['entry_idx']) and math.isfinite(float(row['net_return'])),'Invalid trade')
            elif kind=='paired':
                a,b,u=map(float,[row['actual_return'],row['control_return'],row['uplift']]); require(all(map(math.isfinite,[a,b,u])) and abs(a-b-u)<1e-8,'Invalid uplift')
                require(len(row['control_entries'].split(';'))==len(row['control_returns'].split(';')),'Control length mismatch')
    return {'columns':fields,'row_count':count,'gaps':gaps,'missing_count':sum(g['missing_count'] for g in gaps)}
def inspect_npz(p):
    # Inspect NPY headers without loading arrays or enabling pickle.
    import ast
    arrays={}
    with zipfile.ZipFile(p) as z:
        for n in z.namelist():
            if not n.endswith('.npy'): continue
            with z.open(n) as f:
                require(f.read(6)==b'\x93NUMPY','Invalid NPY magic'); major,minor=f.read(2); require(major in (1,2,3),'Unknown NPY version'); size=struct.unpack('<H' if major==1 else '<I',f.read(2 if major==1 else 4))[0]; require(size<1000000,'Oversized header'); hdr=ast.literal_eval(f.read(size).decode('utf8' if major==3 else 'latin1')); arrays[n]=hdr
    return {'arrays':arrays,'row_count':None,'limitations':['Header inventory only; row alignment and causal feature validation pending']}
def main():
    a=argparse.ArgumentParser(); a.add_argument('--root',type=Path,default=Path.home()/'qepr'); a.add_argument('--legacy',type=Path,default=Path.home()/'btc_backtest'); a.add_argument('--handover',type=Path,default=Path.home()/'qepr_handover'); a.add_argument('--self-test',action='store_true'); args=a.parse_args()
    if args.self_test:
        with tempfile.TemporaryDirectory() as d:
            p=Path(d)/'x.json'; atomic(p,{'a':1}); require(json.loads(p.read_text())=={'a':1},'Atomic write'); require(key({'a':1,'b':2})==key({'b':2,'a':1}),'Canonical key'); require(key({'fee':1})!=key({'fee':2}),'Invalidation'); db=sqlite3.connect(':memory:'); db.executescript(DDL); require(db.execute('pragma integrity_check').fetchone()[0]=='ok','Registry'); print('SELF TEST PASS (4 checks)')
        return
    root,legacy,hand=map(lambda p:p.resolve(),[args.root,args.legacy,args.handover]); require(not any(root.is_relative_to(p) or p.is_relative_to(root) for p in [legacy,hand,Path.home()/'dev/sbe_ts']),'Research root overlaps protected path')
    for d in ['registry','manifests','raw','datasets','cache/bars','cache/detectors','cache/features','cache/controls','cache/simulations','runs','staging','reports','scripts','tests']: (root/d).mkdir(parents=True,exist_ok=True)
    lock=(root/'registry/lock').open('a'); fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
    db=sqlite3.connect(root/'registry/experiments.sqlite',timeout=10); db.execute('pragma foreign_keys=on'); db.executescript(DDL)
    with db: db.execute("UPDATE experiments SET status='interrupted' WHERE status='running'")
    print('Verifying archives and manifests...',flush=True)
    for n in ['python_sources.tar.gz','rust_backtest.tar.gz']:
        with tarfile.open(hand/n,'r:gz') as t:
            for m in t:
                if m.isfile():
                    f=t.extractfile(m)
                    while f.read(1024*1024): pass
        # Read full gzip stream to verify CRC.
        import gzip
        with gzip.open(hand/n,'rb') as f:
            while f.read(1024*1024): pass
    sources=manifest(hand/'python_sources.sha256',legacy); data=manifest(hand/'research_data.sha256',legacy); require(len(sources)==59 and len(data)==624,'Unexpected manifest census')
    source=digest(Path(__file__)); dataset=key(data); config={'schema':1,'legacy':str(legacy),'source':source,'dataset':dataset}; eid=uuid.uuid4().hex; run=root/'runs'/eid; run.mkdir(); atomic(run/'config.json',config)
    with db: db.execute('INSERT INTO experiments VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)',(eid,None,'QEPR-00','Legacy foundation inventory',key(config),source,dataset,13904,'running','E0',now(),None,None,'Historical inventory only'))
    results=[]
    try:
        specs=[('v132_btcusdt_15m.csv','bars',280906),('v139e_parameters/trades.csv','trades',1306597),('v139e_results/paired_observations.csv','paired',161625),('v139c_results/candidates.csv','candidates',5549),('v139e_results/matched_both.csv','survivors',338),('v135_results/features.npz','features',None),('v135_results/metadata.json','metadata',None)]
        for rel,kind,expected in specs:
            p=(legacy/rel).resolve(); require(str(p) in data,f'Unmanifested input {p}'); h=data[str(p)]; aid=key([kind,h,source]); mp=root/'manifests'/f'{aid}.json'; print('Inspecting',rel,flush=True)
            if mp.exists():
                m=json.loads(mp.read_text()); require(m['artifact_id']==aid and m['content_hash']==h and m['source_path']==str(p),'Invalid cached manifest'); require(key(m['inspection'])==m['inspection_hash'],'Corrupt inspection cache')
            else:
                info=inspect_csv(p,kind) if p.suffix=='.csv' else inspect_npz(p) if p.suffix=='.npz' else {'metadata':json.loads(p.read_text()),'row_count':None}
                require(expected is None or info['row_count']==expected,f'Count mismatch {rel}'); require(kind!='bars' or (len(info['gaps'])==22 and info['missing_count']==278),'Gap census mismatch'); require(digest(p)==h,'Input changed during inspection')
                m={'artifact_id':aid,'content_hash':h,'source_path':str(p),'logical_type':kind,'schema_version':1,'inspection':info,'inspection_hash':key(info),'validation_status':'inventory_only','evidence_class':'E1'}; atomic(mp,m)
            with db:
                db.execute('INSERT OR IGNORE INTO artifacts VALUES(?,?,?,?,?,?,?,?)',(aid,kind,1,h,str(p),p.stat().st_size,m['inspection']['row_count'],'inventory_only'))
                db.execute('INSERT INTO experiment_artifacts VALUES(?,?)',(eid,aid)); db.execute('INSERT INTO checkpoints VALUES(?,?,?,?,?,?,?)',(eid,'inventory',kind,h,digest(mp),'completed',now()))
            results.append({'type':kind,'manifest':str(mp),'rows':m['inspection']['row_count']})
        report={'experiment_id':eid,'status':'completed','decision':'insufficient','evidence_class':'E0','source_checksums':len(sources),'data_checksums':len(data),'artifacts':results,'python':sys.version,'platform':platform.platform(),'remaining':['Detector replay inventory and prefix invariance','Feature key alignment and causal audit','Corrected matched controls','Typed adapters beyond inventory','Generic cache dependency and publication recovery tests','Portfolio ledger and later package contracts','Production reuse assessment and full QEPR-B acceptance']}; atomic(run/'manifest.json',report); atomic(root/'reports'/f'{eid}.json',report)
        with db: db.execute("UPDATE experiments SET status='completed',finished_ms=?,decision='insufficient' WHERE id=?",(now(),eid))
        print(json.dumps(report,indent=2)); print('FOUNDATION INVENTORY COMPLETE; QEPR-B NOT ACCEPTED')
    except BaseException:
        with db: db.execute("UPDATE experiments SET status='failed',finished_ms=? WHERE id=?",(now(),eid))
        raise
if __name__=='__main__': main()
