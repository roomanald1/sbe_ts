"""Isolated QEPR-C2 numerical reference; not historical evidence."""
import numpy as np
import hashlib, json, pathlib, os, tempfile

def series(x):
    x=np.asarray(x,dtype=float)
    if x.ndim!=1 or len(x)<2 or not np.isfinite(x).all(): raise ValueError('invalid series')
    return x

def hac(x,lags):
    x=series(x); n=len(x)
    if not isinstance(lags,int) or not 0<=lags<n: raise ValueError('lags')
    z=x-x.mean(); g=np.dot(z,z)/n
    return max(0.,float(g+2*sum((1-k/(lags+1))*np.dot(z[k:],z[:-k])/n for k in range(1,lags+1))))

def ess(x,lags):
    x=series(x); v=np.var(x); h=hac(x,lags)
    return min(len(x),len(x)*v/h) if v>0 and h>0 else None

def metrics(x,lags=0):
    x=series(x)
    if np.any(x<=-1): raise ValueError('bankruptcy requires separate disposition')
    sd=x.std(ddof=1); down=np.sqrt(np.mean(np.minimum(x,0)**2)); h=hac(x,lags)
    equity=np.r_[1.,np.cumprod(1+x)]
    return dict(sharpe=float(np.sqrt(365)*x.mean()/sd) if sd else None, sortino=float(np.sqrt(365)*x.mean()/down) if down else None, hac_sharpe=float(np.sqrt(365)*x.mean()/np.sqrt(h)) if h else None, drawdown=float(np.max(1-equity/np.maximum.accumulate(equity))))

def correlation(x):
    x=np.asarray(x,float)
    if x.ndim!=2 or x.shape[0]<60 or x.shape[1]<1 or not np.isfinite(x).all() or np.any(x.std(axis=0)==0): raise ValueError('incomplete or constant aligned returns')
    return np.atleast_2d(np.corrcoef(x,rowvar=False))

def dimension(c):
    c=np.asarray(c,float)
    if c.ndim!=2 or c.shape[0]!=c.shape[1] or not len(c) or not np.isfinite(c).all() or not np.allclose(c,c.T) or not np.allclose(np.diag(c),1): raise ValueError('invalid correlation')
    e=np.linalg.eigvalsh(c)
    if e.min() < -1e-9: raise ValueError('non PSD')
    return float(e.sum()**2/np.dot(e,e))

def clusters(c,ids,threshold=.8):
    dimension(c); c=np.asarray(c); ids=list(ids)
    if len(ids)!=len(c) or len(set(ids))!=len(ids) or not 0<=threshold<=1: raise ValueError('cluster inputs')
    groups=[(i,) for i in sorted(range(len(ids)),key=lambda i:ids[i])]
    while True:
        pairs=[(min(c[i,j] for i in a for j in b),tuple(ids[i] for i in a),tuple(ids[j] for j in b),p,q) for p,a in enumerate(groups) for q,b in enumerate(groups) if p<q]
        if not pairs: break
        s,_,_,p,q=sorted(pairs,key=lambda t:(-t[0],t[1],t[2]))[0]
        if s<threshold: break
        groups[p]=tuple(sorted(groups[p]+groups[q],key=lambda i:ids[i])); groups.pop(q)
    return [tuple(ids[i] for i in g) for g in groups]

def select(scores,c,ids,k,threshold=.8):
    groups=clusters(c,ids,threshold); membership={i:g for g in groups for i in g}
    if k<0 or set(scores)!=set(ids) or not all(np.isfinite(v) for v in scores.values()): raise ValueError('scores')
    chosen=[]; used=set()
    for i in sorted(ids,key=lambda i:(-scores[i],i)):
        if len(chosen)>=k: break
        if membership[i] not in used: chosen.append(i); used.add(membership[i])
    return chosen

def main():
    tests=[]
    def check(name,condition):
        assert condition,name
        tests.append(name); print('PASS',name)
    def rejects(fn):
        try: fn()
        except ValueError: return True
        return False
    check('HAC zero lag',np.isclose(hac([1,2,3],0),2/3))
    check('HAC Bartlett reference',np.isclose(hac([1,2,3,4],1),1.5625))
    check('constant ESS undefined',ess([1,1,1],1) is None)
    check('positive dependence reduces ESS',ess(np.arange(100),5)<100)
    check('drawdown 25 percent',np.isclose(metrics([.2,-.25])['drawdown'],.25))
    check('missing returns rejected',rejects(lambda:metrics([0,np.nan])))
    check('identity dimension',np.isclose(dimension(np.eye(3)),3))
    check('duplicate dimension',np.isclose(dimension(np.ones((3,3))),1))
    check('non PSD rejected',rejects(lambda:dimension([[1,2],[2,1]])))
    x=np.arange(60.); c=correlation(np.column_stack([x,x,-x])); ids=['a','b','c']
    check('signed complete linkage',clusters(c,ids)==[('a','b'),('c',)])
    check('cluster constrained selection',select(dict(a=3,b=2,c=1),c,ids,3)==['a','c'])
    check('empty selection',select(dict(a=3,b=2,c=1),c,ids,0)==[])
    check('constant correlation rejected',rejects(lambda:correlation(np.ones((60,2)))))
    check('insufficient coverage rejected',rejects(lambda:correlation(np.ones((59,2)))))
    h=hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest(); report=dict(status='prototype_tests_passed',evidence_class='E0',source_sha256=h,tests=tests,limitations=['HAC ESS diagnostic only; not irregular trade or reused-control inference','Caller must supply verified aligned training-only daily returns','Complete linkage and one-per-cluster selection provisional; not final weighted selection','No SPA, historical replay, parameter stability gate or registry integration'])
    p=pathlib.Path.home()/'qepr/reports'; p.mkdir(parents=True,exist_ok=True)
    with tempfile.NamedTemporaryFile(mode='w',dir=p,delete=False) as f:
        json.dump(report,f,indent=2); f.flush(); os.fsync(f.fileno())
    dest=p/f'c2-reference-{h}.json'; os.replace(f.name,dest); print(dest); print(json.dumps(report,indent=2))
if __name__=='__main__': main()
