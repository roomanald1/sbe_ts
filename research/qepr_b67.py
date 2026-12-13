#!/usr/bin/env python3
"""QEPR B6/B7 prototype contracts; synthetic evidence only. Python 3.10+."""
import hashlib, json, os, sqlite3, tempfile, subprocess, sys, signal, fcntl
from dataclasses import dataclass, asdict
from pathlib import Path
from decimal import Decimal as D
from collections import Counter

def require(x, msg):
    if not x: raise ValueError(msg)
def key(x):
    return hashlib.sha256(json.dumps(x,sort_keys=True,separators=(',',':'),allow_nan=False).encode()).hexdigest()
def publish(path, data):
    path.parent.mkdir(parents=True,exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent,delete=False) as f:
        f.write(data); f.flush(); os.fsync(f.fileno()); tmp=f.name
    os.replace(tmp,path)
    fd=os.open(path.parent,os.O_DIRECTORY)
    try: os.fsync(fd)
    finally: os.close(fd)

@dataclass(frozen=True)
class Opportunity:
    entry: int
    segment: int
    stratum: tuple
    horizon: int
    detector: str
    timeframe: str
    direction: int
    last_available: int
    symbol: str='BTCUSDT'
    def valid(self):
        return self.horizon>0 and self.entry>=0 and self.entry+self.horizon<=self.last_available

def controls(actual, pool, forbidden, seed, k):
    """Indices in one validated contiguous bar series; stratum must be causal.
    forbidden contains all actual-detector/TF/side entry indices, not just selected trades.
    Horizon coverage is retrospective eligibility, never a predictor.
    """
    require(k in (5,20,50),'unsupported sensitivity')
    require(actual.valid(),'actual horizon unavailable')
    eligible=set()
    for c in pool:
        if (c.symbol==actual.symbol and c.segment==actual.segment and c.stratum==actual.stratum
            and c.timeframe==actual.timeframe and c.direction==actual.direction
            and c.horizon==actual.horizon and c.valid() and c.entry!=actual.entry
            and c.entry not in forbidden): eligible.add(c.entry)
    ranked=sorted(eligible,key=lambda i:(key([seed,asdict(actual),i]),i))
    return ranked[:k]

def dependence(assignments):
    """Intervals are half-open, grouped by symbol and segment; report reuse and pair overlap."""
    counts=Counter((s,g,i) for s,g,i,h in assignments)
    groups={}
    for s,g,i,h in assignments:
        require(h>0,'invalid horizon'); groups.setdefault((s,g),[]).append((i,i+h))
    import heapq
    pairs=0
    for intervals in groups.values():
        heap=[]
        for start,end in sorted(intervals):
            while heap and heap[0]<=start: heapq.heappop(heap)
            pairs+=len(heap); heapq.heappush(heap,end)
    return {'assignments':len(assignments),'unique_entries':len(counts),'max_reuse':max(counts.values(),default=0),'overlapping_pairs':pairs}

@dataclass(frozen=True)
class Reservation:
    id: str
    symbol: str
    cash: D
@dataclass(frozen=True)
class Fill:
    id: str
    reservation: str
    symbol: str
    quantity: D
    price: D
    fee: D

class Ledger:
    """Long-only spot reference, no leverage, shorting, FX or external flows."""
    def __init__(self,cash):
        require(cash.is_finite() and cash>=0,'invalid cash'); self.cash=cash; self.initial=cash; self.res={}; self.pos={}; self.ids=set(); self.fees=D(0); self.cost=D(0); self.proceeds=D(0)
    def free(self): return self.cash-sum((r.cash for r in self.res.values()),D(0))
    def reserve(self,r):
        require(r.id not in self.ids and r.cash.is_finite() and 0<r.cash<=self.free(),'invalid reservation'); self.res[r.id]=r; self.ids.add(r.id)
    def cancel(self,id): del self.res[id]
    def buy(self,f):
        r=self.res[f.reservation]; self.check(f); amount=f.quantity*f.price+f.fee
        require(f.symbol==r.symbol and amount<=r.cash,'reservation exceeded')
        self.cash-=amount; self.cost+=f.quantity*f.price; self.fees+=f.fee; self.pos[f.symbol]=self.pos.get(f.symbol,D(0))+f.quantity; self.ids.add(f.id)
        left=r.cash-amount
        if left: self.res[r.id]=Reservation(r.id,r.symbol,left)
        else: del self.res[r.id]
        self.audit()
    def check(self,f):
        require(f.id not in self.ids and all(x.is_finite() for x in (f.quantity,f.price,f.fee)) and f.quantity>0 and f.price>0 and f.fee>=0,'invalid or duplicate fill')
    def sell(self,f):
        self.check(f); require(f.quantity<=self.pos.get(f.symbol,D(0)),'oversell'); amount=f.quantity*f.price-f.fee
        require(self.free()+amount>=0,'cash deficit'); self.cash+=amount; self.proceeds+=f.quantity*f.price; self.fees+=f.fee; self.pos[f.symbol]-=f.quantity; self.ids.add(f.id); self.audit()
    def audit(self):
        require(self.cash==self.initial-self.cost+self.proceeds-self.fees and self.free()>=0 and all(q>=0 for q in self.pos.values()),'ledger invariant')
    def mark(self,prices):
        gross=D(0)
        for s,q in self.pos.items():
            if q:
                p=prices[s]; require(p.is_finite() and p>0,'invalid mark'); gross+=q*p
        return {'equity':self.cash+gross,'gross':gross,'reserved':self.cash-self.free()}

class Cache:
    """Separate prototype registry; immutable artifacts, invalidation returns affected IDs."""
    def __init__(self,path):
        self.db=sqlite3.connect(path); self.db.execute('PRAGMA foreign_keys=ON'); self.db.executescript('CREATE TABLE IF NOT EXISTS node(id TEXT PRIMARY KEY); CREATE TABLE IF NOT EXISTS edge(child TEXT REFERENCES node(id),parent TEXT REFERENCES node(id),PRIMARY KEY(child,parent));')
    def add(self,kind,config,parents):
        parents=sorted(set(parents)); id=key([kind,config,parents])
        with self.db:
            self.db.execute('INSERT OR IGNORE INTO node VALUES(?)',(id,))
            self.db.executemany('INSERT OR IGNORE INTO edge VALUES(?,?)',[(id,p) for p in parents])
        return id
    def affected(self,id):
        return {r[0] for r in self.db.execute('WITH RECURSIVE a(id) AS (SELECT id FROM node WHERE id=? UNION SELECT edge.child FROM edge JOIN a ON edge.parent=a.id) SELECT id FROM a',(id,))}

def rejected(fn):
    try: fn()
    except (ValueError,KeyError,sqlite3.IntegrityError): return
    raise AssertionError('expected rejection')

def tests():
    a=Opportunity(10,0,('x',),4,'A','15m',1,100)
    pool=[Opportunity(i,0,('x',),4,'control','15m',1,100) for i in range(90)]+[Opportunity(91,1,('x',),4,'control','15m',1,100)]
    r=controls(a,pool,{11},42,50)
    assert len(r)==50 and not {10,11,91}.intersection(r)
    assert r==controls(a,list(reversed(pool)),{11},42,50)
    assert r[:5]==controls(a,pool,{11},42,5) and r[:20]==controls(a,pool,{11},42,20)
    assert len(controls(a,pool[:2],set(),42,50))==2
    assert dependence([('BTC',0,1,4),('BTC',0,1,4),('BTC',0,5,4)])=={'assignments':3,'unique_entries':2,'max_reuse':2,'overlapping_pairs':1}
    l=Ledger(D(100)); l.reserve(Reservation('r','BTC',D(60)))
    rejected(lambda:l.reserve(Reservation('r2','BTC',D(41))))
    f=Fill('f','r','BTC',D(2),D(20),D(1)); l.buy(f); rejected(lambda:l.buy(f)); l.cancel('r')
    assert l.mark({'BTC':D(25)})['equity']==D(109)
    rejected(lambda:l.sell(Fill('bad','','BTC',D(3),D(25),D(1))))
    l.sell(Fill('s','','BTC',D(2),D(25),D(1))); assert l.cash==D(108)
    with tempfile.TemporaryDirectory() as td:
        p=Path(td); c=Cache(p/'cache.sqlite'); raw=c.add('raw',1,[]); feat=c.add('feature',1,[raw]); sim=c.add('sim',1,[feat]); stat=c.add('stats',1,[sim]); other=c.add('other',1,[])
        assert c.affected(feat)=={feat,sim,stat} and other not in c.affected(raw)
        assert c.add('sim',1,[feat])==sim and c.add('sim',2,[feat])!=sim
        rejected(lambda:c.add('bad',1,['missing'])); c.db.close()
        target=p/'published'; publish(target,b'old')
        # Kill after durable staging, before rename. No production files touched.
        code='import os,sys,signal; f=open(sys.argv[1],"wb"); f.write(b"new"); f.flush(); os.fsync(f.fileno()); print("ready",flush=True); signal.pause()'
        proc=subprocess.Popen([sys.executable,'-c',code,str(p/'stage')],stdout=subprocess.PIPE,text=True)
        try:
            assert proc.stdout.readline().strip()=='ready'; proc.kill(); assert proc.wait()==-signal.SIGKILL
        finally:
            if proc.poll() is None: proc.kill(); proc.wait()
            proc.stdout.close()
        assert target.read_bytes()==b'old'; (p/'stage').unlink(); publish(target,b'new'); assert target.read_bytes()==b'new'
        # Kill a writer with an uncommitted SQLite transaction.
        db=p/'crash.sqlite'
        with sqlite3.connect(db) as con: con.execute('CREATE TABLE t(x)'); con.execute('INSERT INTO t VALUES(1)')
        code='import sqlite3,sys,signal; c=sqlite3.connect(sys.argv[1]); c.execute("INSERT INTO t VALUES(2)"); print("ready",flush=True); signal.pause()'
        proc=subprocess.Popen([sys.executable,'-c',code,str(db)],stdout=subprocess.PIPE,text=True)
        try:
            assert proc.stdout.readline().strip()=='ready'; proc.kill(); assert proc.wait()==-signal.SIGKILL
        finally:
            if proc.poll() is None: proc.kill(); proc.wait()
            proc.stdout.close()
        with sqlite3.connect(db) as con: assert con.execute('SELECT x FROM t').fetchall()==[(1,)] and con.execute('PRAGMA integrity_check').fetchone()==('ok',)
    return ['same-segment controls','nested deterministic sampling','coverage shortfall','reuse and overlap','cash conservation and partial reservation','duplicate and oversell rejection','recursive dependency traversal','cache identity and missing parent rejection','SIGKILL staging recovery','SIGKILL SQLite rollback']

if __name__=='__main__':
    results=tests(); print('\n'.join('PASS '+r for r in results))
    if '--self-test' not in sys.argv:
        root=Path.home()/'qepr'; (root/'registry').mkdir(parents=True,exist_ok=True)
        with (root/'registry'/'lock').open('a') as lock:
            fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
            report={'status':'prototype_tests_passed','evidence_class':'E0','tests':results,'source_sha256':hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),'remaining':['historical control adapter and simulations','production registry integration','artifact dependency invalidation integration','shorts, financing, FX, mark freshness and full portfolio replay','detector prefix invariance and production reuse']}
            path=root/'reports'/('b67-'+key(report)+'.json'); publish(path,json.dumps(report,indent=2).encode()); print(path); print(json.dumps(report,indent=2))
