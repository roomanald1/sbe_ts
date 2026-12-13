#!/usr/bin/env python3
"""QEPR-C isolated E0 reference fixtures; no historical or production access."""
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import tempfile
import numpy as np

DAY = 86400000

def require(ok, reason):
    if not ok:
        raise ValueError(reason)

def ms(y,m=1):
    return int(dt.datetime(y,m,1,tzinfo=dt.timezone.utc).timestamp()*1000)

def months(t,n):
    d=dt.datetime.fromtimestamp(t/1000,dt.timezone.utc)
    k=d.year*12+d.month-1+n
    return ms(k//12,k%12+1)

def folds(start,end,rolling=None):
    require(rolling in (None,12,24,36),'invalid window')
    return [(max(start,months(ms(y),-rolling)) if rolling else start,ms(y),ms(y),min(end,ms(y+1))) for y in range(2022,2027) if start<ms(y)<end]

def inner_folds(start,end):
    b=months(start,12); out=[]
    while months(b,6)<=end:
        out.append((start,b,b,months(b,6))); b=months(b,6)
    return out

def training_mask(decision,available,outcome,control_outcome,start,cutoff,embargo=0):
    d,a,o,c=map(np.asarray,(decision,available,outcome,control_outcome))
    require(d.shape==a.shape==o.shape==c.shape,'shape mismatch')
    require(np.all(np.isfinite(d)) and np.all(np.isfinite(a)) and np.all(a<=d),'future or missing feature')
    require(embargo>=0,'negative embargo')
    return (d>=start)&(d<cutoff-embargo)&np.isfinite(o)&np.isfinite(c)&(o>=d)&(c>=d)&(o<cutoff-embargo)&(c<cutoff-embargo)

def fit_quantiles(x,mask,columns):
    forbidden={'entry_idx','entry_raw','risk_pct','reward_pct','reward_risk'}
    require(not forbidden.intersection(columns),'entry-only predictor')
    x=np.asarray(x,float); mask=np.asarray(mask,bool)
    require(x.ndim==2 and x.shape==(len(mask),len(columns)) and len(set(columns))==len(columns),'invalid shape or columns')
    require(mask.any() and np.isfinite(x[mask]).all(),'missing training values')
    return np.quantile(x[mask],[1/3,2/3],axis=0)

def stationary_indices(days,block,reps,seed):
    days=np.asarray(days)
    require(days.ndim==1 and len(days)>1 and np.all(np.diff(days)==DAY),'incomplete calendar')
    require(block>=1 and reps>=1,'invalid bootstrap settings')
    rng=np.random.Generator(np.random.PCG64(seed)); n=len(days)
    idx=np.empty((reps,n),dtype=np.int32); idx[:,0]=rng.integers(n,size=reps)
    for j in range(1,n):
        # Restart at calendar end rather than crossing the fold boundary.
        prev=idx[:,j-1]; restart=(rng.random(reps)<1/block)|(prev==n-1)
        idx[:,j]=np.where(restart,rng.integers(n,size=reps),prev+1)
    return idx

def ratio_bootstrap(numerator,denominator,idx):
    a,b=np.asarray(numerator,float),np.asarray(denominator,float)
    require(a.ndim==1 and a.shape==b.shape and np.isfinite(a).all() and np.isfinite(b).all() and (b>=0).all() and b.sum()>0,'invalid daily totals')
    require(np.all(a[b==0]==0),'nonzero numerator on zero-count day')
    require(idx.ndim==2 and idx.shape[1]==len(a) and idx.min()>=0 and idx.max()<len(a),'invalid draws')
    den=b[idx].sum(axis=1); require(np.all(den>0),'undefined bootstrap replicate')
    draws=a[idx].sum(axis=1)/den
    return {'estimate':float(a.sum()/b.sum()),'lower95':float(np.quantile(draws,.025)),'upper95':float(np.quantile(draws,.975)),'one_sided_lower95':float(np.quantile(draws,.05))}

def holm(pvalues,expected_ids):
    require(set(pvalues)==set(expected_ids) and len(expected_ids)==len(set(expected_ids)),'incomplete family')
    require(all(np.isfinite(p) and 0<=p<=1 for p in pvalues.values()),'invalid p-value')
    out={}; prev=0.; n=len(pvalues)
    for i,(k,p) in enumerate(sorted(pvalues.items(),key=lambda kv:(kv[1],kv[0]))):
        prev=max(prev,min(1.,(n-i)*p)); out[k]=prev
    return out

def fingerprint(trades):
    # Exact supplied economic values; upstream must freeze units/precision.
    rows=sorted(json.dumps(r,sort_keys=True,separators=(',',':'),allow_nan=False) for r in trades)
    return hashlib.sha256(('qepr:trade-fingerprint:v1\n'+'\n'.join(rows)).encode()).hexdigest()

def neighbours(point,grid):
    require(len(point)==len(grid),'grid mismatch'); out=[]
    for i,g in enumerate(grid):
        require(len(set(g))==len(g) and point[i] in g,'invalid grid')
        j=g.index(point[i])
        for k in (j-1,j+1):
            if 0<=k<len(g):
                p=list(point); p[i]=g[k]; out.append(tuple(p))
    return out

def midranks(values):
    v=np.asarray(values,float); require(v.ndim==1 and np.isfinite(v).all(),'missing metric')
    if not len(v): return v
    return np.array([(np.sum(v<x)+.5*np.sum(v==x))/len(v) for x in v])

def rank_base(rows):
    # Four non-diversification components only; not final C selection.
    ids=sorted(rows)
    if not ids:return []
    a=np.array([rows[k] for k in ids],float)
    require(a.shape==(len(ids),4),'expected four metrics')
    a[:,3]=np.minimum(a[:,3],10) # proposed frequency cap, not frozen protocol
    s=sum(w*midranks(a[:,j]) for j,w in enumerate([.30,.25,.20,.05]))/.80
    return sorted(zip(ids,map(float,s)),key=lambda x:(-x[1],x[0]))

def rejects(fn):
    try:fn()
    except ValueError:return
    raise AssertionError('expected rejection')

def tests():
    passed=[]
    def check(name,ok):
        if not ok:raise AssertionError(name)
        passed.append(name);print('PASS',name,flush=True)
    f=folds(ms(2019),ms(2026,12)); check('five expanding folds and truncated coverage',len(f)==5 and f[-1][-1]==ms(2026,12))
    check('rolling calendar windows',folds(ms(2019),ms(2027),24)[0][0]==ms(2020))
    check('nested six-month folds',len(inner_folds(ms(2019),ms(2022)))==4)
    d=np.array([1,2,3,4]); mask=training_mask(d,d,[5,10,6,np.nan],[5,5,10,5],0,10)
    check('strict outcome and control purge',mask.tolist()==[True,False,False,False])
    rejects(lambda:training_mask(d,d+1,d,d,0,10)); check('future availability rejected',True)
    x=np.array([[1.],[2.],[100.]]); m=np.array([True,True,False]); q=fit_quantiles(x,m,['rsi']);x[-1]=99999
    check('outer mutation cannot change fitted quantiles',np.array_equal(q,fit_quantiles(x,m,['rsi'])))
    rejects(lambda:fit_quantiles(x,m,['entry_raw']));check('entry-only predictor rejected',True)
    days=np.arange(20)*DAY; idx=stationary_indices(days,7,2000,13904)
    check('deterministic shared calendar draws',np.array_equal(idx,stationary_indices(days,7,2000,13904)))
    rejects(lambda:stationary_indices(days[[0,2]],7,2,1));check('missing calendar rejected',True)
    a=np.arange(1,21,dtype=float); b=a*2
    r=ratio_bootstrap(a,b,idx);check('joint numerator denominator bootstrap',all(v==.5 for v in r.values()))
    check('Holm known reference',holm({'a':.01,'b':.03,'c':.04},['a','b','c'])=={'a':.03,'b':.06,'c':.06})
    rejects(lambda:holm({'a':.01},['a','b']));check('incomplete multiplicity family rejected',True)
    t=[{'entry':1,'exit':2,'return':.1},{'entry':3,'exit':4,'return':-.1}];check('order-independent exact fingerprint',fingerprint(t)==fingerprint(t[::-1]) and fingerprint(t)!=fingerprint(t[:1]))
    check('one-coordinate grid adjacency',set(neighbours((2,10),[[1,2,3],[10,20]]))=={(1,10),(3,10),(2,20)})
    check('stable ranking ties and empty selection',rank_base({'z':[1,2,3,4],'a':[1,2,3,4]})[0][0]=='a' and rank_base({})==[])
    return passed

if __name__=='__main__':
    passed=tests(); source=hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    report={'status':'prototype_tests_passed','evidence_class':'E0','source_sha256':source,'numpy':np.__version__,'tests':passed,'limitations':['No historical execution or registry integration','Calendar-end restart bootstrap variant requires statistical validation; not certified stationary bootstrap','Holm requires valid externally supplied p-values and complete family','No reused-control inference, ESS, SPA or final diversification selection','No durable event-key adapter or full leakage certification','Protocol defaults remain provisional']}
    root=Path.home()/'qepr'/'reports';root.mkdir(parents=True,exist_ok=True)
    path=root/f'c-reference-{source}.json'
    with tempfile.NamedTemporaryFile(mode='w',dir=root,delete=False) as f:
        json.dump(report,f,indent=2);f.flush();os.fsync(f.fileno());tmp=f.name
    os.replace(tmp,path)
    print(path);print(json.dumps(report,indent=2))
