"""QEPR-C3 isolated E0 reference. No historical inputs or production access."""
import numpy as np
import hashlib, json, pathlib, tempfile, os

def stationary_indices(n, reps, block, seed):
    if n<2 or reps<1 or block<1: raise ValueError('bootstrap dimensions')
    rng=np.random.default_rng(seed); a=np.empty((reps,n),dtype=np.int64)
    a[:,0]=rng.integers(n,size=reps)
    for t in range(1,n):
        a[:,t]=np.where(rng.random(reps)<1/block,rng.integers(n,size=reps),(a[:,t-1]+1)%n)
    return a

def matrix(x):
    x=np.asarray(x,float)
    if x.ndim!=2 or min(x.shape)<1 or not np.isfinite(x).all(): raise ValueError('invalid matrix')
    return x

def spa_reference(d, block=14, reps=2000, seed=13904):
    # Positive benchmark-relative daily performance is favourable.
    # Circular stationary-bootstrap long-run variance with finite-sample weights.
    d=matrix(d); n,m=d.shape
    if n<60 or reps<100 or not 1<=block<=n: raise ValueError('insufficient SPA inputs')
    mu=d.mean(0); z=d-mu; var=np.mean(z*z,axis=0); q=1-1/block
    for k in range(1,n):
        weight=(1-k/n)*q**k+(k/n)*q**(n-k)
        var+=2*weight*np.sum(z[k:]*z[:-k],axis=0)/n
    if np.any(var<=1e-24): raise ValueError('degenerate long-run variance')
    sd=np.sqrt(var); t=np.sqrt(n)*mu/sd; observed=max(0.,float(t.max()))
    consistent=np.where(t < -np.sqrt(2*np.log(np.log(n))),mu,0.)
    centers=[np.minimum(mu,0),consistent,np.zeros(m)]
    counts=np.zeros(3,int)
    # Shared draws across all candidates, bounded replicate batches.
    rng=np.random.default_rng(seed)
    for start in range(0,reps,32):
        idx=stationary_indices(n,min(32,reps-start),block,int(rng.integers(2**63)))
        boot=np.stack([z[i].mean(0) for i in idx])
        for j,c in enumerate(centers):
            stat=np.maximum(0,np.max(np.sqrt(n)*(boot+c)/sd,axis=1))
            counts[j]+=np.count_nonzero(stat>=observed)
    return dict(statistic=observed,p_lower=(int(counts[0])+1)/(reps+1),p_consistent=(int(counts[1])+1)/(reps+1),p_upper=(int(counts[2])+1)/(reps+1))

def factor_fit(y,f,lags=5):
    f=matrix(f); y=np.asarray(y,float); n=len(f)
    if y.shape!=(n,) or not np.isfinite(y).all() or n<=f.shape[1]+1 or not 0<=lags<n: raise ValueError('regression inputs')
    x=np.column_stack([np.ones(n),f]); b,_,rank,_=np.linalg.lstsq(x,y,rcond=None)
    if rank!=x.shape[1]: raise ValueError('rank deficient factors')
    e=y-x@b; s=x*e[:,None]; meat=s.T@s
    for k in range(1,lags+1):
        g=s[k:].T@s[:-k]; meat+=(1-k/(lags+1))*(g+g.T)
    bread=np.linalg.inv(x.T@x); cov=bread@meat@bread
    return dict(alpha=float(b[0]),beta=b[1:].tolist(),alpha_hac_se=float(np.sqrt(max(0,cov[0,0]))),r2=float(1-e@e/np.sum((y-y.mean())**2)) if np.var(y)>0 else None)

def stability(neighbours):
    # Caller supplies original-grid eligible adjacent trials, not just winners.
    a=np.asarray(neighbours,float)
    if a.ndim!=1 or not np.isfinite(a).all(): raise ValueError('neighbours')
    return dict(n=len(a),positive=int(np.sum(a>0)),median=float(np.median(a)) if len(a) else None,passed=bool(len(a)>=2 and np.sum(a>0)*2>=len(a)))

def reuse_diagnostics(assignments):
    from collections import Counter
    counts=Counter(c for row in assignments for c in row)
    if any(len(set(row))!=len(row) for row in assignments): raise ValueError('duplicate within draw')
    n=sum(counts.values())
    return dict(draws=n,unique=len(counts),reused=n-len(counts),max_reuse=max(counts.values(),default=0),concentration=sum(v*v for v in counts.values())/n**2 if n else None)

def percentile(x):
    x=np.asarray(x,float)
    if x.ndim!=1 or not len(x) or not np.isfinite(x).all(): raise ValueError('rank inputs')
    return np.array([(np.sum(x<v)+.5*np.sum(x==v))/len(x) for v in x])

def greedy(ids, metrics, corr, groups, k):
    # Four columns: profitability, robustness, efficiency, frequency utility.
    ids=list(ids); m=matrix(metrics); c=matrix(corr); n=len(ids)
    if len(set(ids))!=n or m.shape!=(n,4) or c.shape!=(n,n) or len(groups)!=n or k<0 or not np.allclose(c,c.T) or not np.allclose(np.diag(c),1) or np.linalg.eigvalsh(c).min()<-1e-9: raise ValueError('selection inputs')
    base=np.column_stack([percentile(m[:,j]) for j in range(4)])@np.array([.30,.25,.20,.05]); chosen=[]; used=set()
    while len(chosen)<k:
        pool=[i for i in range(n) if groups[i] not in used]
        if not pool: break
        score=base[pool].copy()
        if chosen: score+=.20*percentile(-np.max(np.abs(c[np.ix_(pool,chosen)]),axis=1))
        i=pool[min(range(len(pool)),key=lambda j:(-score[j],ids[pool[j]]))]; chosen.append(i); used.add(groups[i])
    return [ids[i] for i in chosen]

def main():
    tests=[]
    def check(name,ok):
        if not ok: raise AssertionError(name)
        tests.append(name); print('PASS',name)
    def rejects(fn):
        try: fn()
        except ValueError: return True
        return False
    a=stationary_indices(80,100,14,42)
    check('stationary draws reproducible',np.array_equal(a,stationary_indices(80,100,14,42)))
    check('circular continuation',np.mean(a[:,1:]==(a[:,:-1]+1)%80)>.85)
    check('iid block one',np.mean(stationary_indices(80,100,1,42)[:,1:]==0)<.03)
    rng=np.random.default_rng(7); d=rng.normal(0,.01,(240,3))
    r=spa_reference(d+.01,reps=499); check('strong positive SPA fixture',r['p_consistent']<.05)
    r=spa_reference(d-.01,reps=499); check('negative control SPA fixture',r['p_consistent']==1)
    r=spa_reference(d+np.array([.001,-.01,0]),reps=499); check('SPA p-value ordering',r['p_lower']<=r['p_consistent']<=r['p_upper'])
    check('degenerate SPA rejected',rejects(lambda:spa_reference(np.ones((80,2)))))
    f=rng.normal(size=(100,2)); r=factor_fit(.003+f@np.array([.7,-.2]),f)
    check('factor coefficients',np.allclose(r['beta'],[.7,-.2]) and np.isclose(r['alpha'],.003))
    check('rank deficient factors rejected',rejects(lambda:factor_fit(f[:,0],np.column_stack([f[:,0],f[:,0]]))))
    check('parameter stability boundary',stability([.01,-.01])['passed'] and not stability([.01])['passed'] and not stability([0,-.01])['passed'])
    check('reuse accounting',reuse_diagnostics([[1,2],[2,3]])['reused']==1)
    check('duplicate control rejected',rejects(lambda:reuse_diagnostics([[1,1]])))
    check('midrank ties',np.allclose(percentile([1,1,2]),[1/3,1/3,5/6]))
    ids=['a','b','c']; m=np.array([[3,3,3,3],[2,2,2,2],[1,1,1,1]]); c=np.array([[1,.9,0],[.9,1,0],[0,0,1]])
    check('cluster cap',greedy(ids,m,c,[0,0,1],3)==['a','c'])
    check('stable selection ties',greedy(['b','a'],np.ones((2,4)),np.eye(2),[0,1],1)==['a'])
    check('missing metrics rejected',rejects(lambda:greedy(ids,m*np.nan,c,[0,0,1],2)))
    h=hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest(); report=dict(status='prototype_tests_passed',evidence_class='E0',source_sha256=h,tests=tests,limitations=['SPA reference requires independent numerical parity and null calibration; global test only','Caller must verify aligned complete training-only benchmark-relative daily streams and full trial family','Reuse counts are diagnostics, not dependence-adjusted inference','Stability caller must verify original-grid adjacency and eligible census','Greedy score requires precomputed frequency utility, eligibility gates and cluster labels; overlap not integrated','No historical execution, registry integration or full selection leakage certification'])
    p=pathlib.Path.home()/'qepr/reports'; p.mkdir(parents=True,exist_ok=True)
    with tempfile.NamedTemporaryFile(mode='w',dir=p,delete=False) as f:
        json.dump(report,f,indent=2); f.flush(); os.fsync(f.fileno())
    dest=p/f'c3-reference-{h}.json'; os.replace(f.name,dest); print(dest); print(json.dumps(report,indent=2))
if __name__=='__main__': main()
