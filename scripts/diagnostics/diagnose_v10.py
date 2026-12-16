#!/usr/bin/env python3
"""Offline SQL instrumentation manifest and measured counter comparison. Never modifies Rust or DBs."""
import argparse, datetime, hashlib, json, math, pathlib, tempfile, shutil, zipfile
import diagnose_v9 as v9
ROOT=pathlib.Path(__file__).resolve().parents[2]
METRICS=('calls','elapsed_ns','rows','vm_steps','errors')

def load(path):
    p=pathlib.Path(path)
    if p.suffix=='.zip':
        with zipfile.ZipFile(p) as z:
            i=z.getinfo('evidence.json')
            if i.file_size>20_000_000:raise ValueError('oversize evidence')
            return json.loads(z.read(i))
    if p.stat().st_size>20_000_000:raise ValueError('oversize evidence')
    return json.loads(p.read_text())

def manifest(evidence,root):
    if evidence.get('operations'):
        result=[];cache={}
        for item in evidence['operations']:
            file,fn,sql_id=item.get('file'),item.get('function'),item.get('sql_id')
            if file not in v9.FILES:continue
            if file not in cache:
                p=root/file
                if p.is_file() and p.stat().st_size<=2_000_000:
                    t=p.read_text(errors='replace');cache[file]=(hashlib.sha256(t.encode()).hexdigest(),v9.extract(t,file))
                else:cache[file]=(None,[])
            digest,queries=cache[file]
            matches=[r for r in queries if r['function']==fn and r['id']==sql_id]
            result.append({**item,'source_sha256':digest,'current_lines':[r['line'] for r in matches],
                           'status':'MATCHED' if matches else 'UNVERIFIED'})
        return result
    result=[];cache={};seen=set()
    for q in evidence.get('ranked',[]):
        for loc in q.get('locations',[q]):
            file,fn=loc['file'],loc['function']
            if file not in v9.FILES:continue
            if file not in cache:
                p=root/file
                if p.is_file() and p.stat().st_size<=2_000_000:
                    t=p.read_text(errors='replace');cache[file]=(hashlib.sha256(t.encode()).hexdigest(),v9.extract(t,file))
                else:cache[file]=(None,[])
            digest,queries=cache[file]
            matches=[r for r in queries if r['function']==fn and r['id']==q['id']]
            key=(file,fn,q['id'])
            if key in seen:continue
            seen.add(key)
            # Same SQL in same function aggregated intentionally; do not claim exact callsite attribution.
            op='scout.sql.'+hashlib.sha256('|'.join(key).encode()).hexdigest()[:20]
            result.append({'operation_id':op,'sql_id':q['id'],'file':file,'function':fn,'historical_line':loc['line'],'current_lines':[r['line'] for r in matches],'source_sha256':digest,'status':'MATCHED' if matches else 'UNVERIFIED','sql':q['sql'],'static_rank':q['rank'],'plan_flags':sorted({f for o in q.get('observations',[]) for f in o.get('flags',[])})})
    return result

def num(x):return type(x) in (int,float) and math.isfinite(x) and x>=0

def compare(a,b,operations):
    known={r['operation_id'] for r in operations if r['status']=='MATCHED'};out=[];issues=[]
    if a.get('schema')!='sbe.sql.metrics.v1' or b.get('schema')!='sbe.sql.metrics.v1':raise ValueError('unsupported metrics schema')
    for worker,y in b.get('workers',{}).items():
        x=a.get('workers',{}).get(worker,{})
        if not y.get('identity') or x.get('identity')!=y.get('identity') or not y.get('epoch') or x.get('epoch')!=y.get('epoch') or not y.get('build_id') or x.get('build_id')!=y.get('build_id'):
            issues.append({'worker':worker,'reason':'identity, build or counter epoch missing/changed'});continue
        t0,t1=x.get('monotonic_ns'),y.get('monotonic_ns')
        if not(num(t0) and num(t1) and t1>t0):issues.append({'worker':worker,'reason':'invalid interval'});continue
        sec=(t1-t0)/1e9
        for op,end in y.get('operations',{}).items():
            if op not in known:issues.append({'worker':worker,'operation_id':op,'reason':'unmapped operation'});continue
            start=x.get('operations',{}).get(op,{})
            delta={k:end[k]-start[k] if num(start.get(k)) and num(end.get(k)) and end[k]>=start[k] else None for k in METRICS}
            if delta['calls'] is None or delta['elapsed_ns'] is None:issues.append({'worker':worker,'operation_id':op,'reason':'required counters missing/reset'});continue
            if delta['calls']==0 and any(v for k,v in delta.items() if k!='calls' and v is not None):issues.append({'worker':worker,'operation_id':op,'reason':'inconsistent completed-operation counters'});continue
            calls=delta['calls'];out.append({'worker':worker,'operation_id':op,'build_id':y['build_id'],'seconds':sec,'delta':delta,'calls_per_second':calls/sec,'elapsed_ms_per_second':delta['elapsed_ns']/1e6/sec,'mean_ms':delta['elapsed_ns']/1e6/calls if calls else None,'vm_steps_per_second':delta['vm_steps']/sec if delta['vm_steps'] is not None else None})
        for op in x.get('operations',{}).keys()-y.get('operations',{}).keys():issues.append({'worker':worker,'operation_id':op,'reason':'operation missing from end sample'})
    for worker in a.get('workers',{}).keys()-b.get('workers',{}).keys():issues.append({'worker':worker,'reason':'worker missing from end sample'})
    return sorted(out,key=lambda r:-r['elapsed_ms_per_second']),issues

def main():
    p=argparse.ArgumentParser();p.add_argument('--current',required=True);p.add_argument('--before');p.add_argument('--after');p.add_argument('--out',type=pathlib.Path,default=v9.v8.DOWNLOADS);a=p.parse_args()
    if bool(a.before)!=bool(a.after):p.error('supply both counter snapshots or neither')
    ops=manifest(load(a.current),ROOT);ranking,issues=compare(load(a.before),load(a.after),ops) if a.before else ([],[])
    d={'operations':ops,'measured_ranking':ranking,'measurement_issues':issues,'measurement_status':'OBSERVED' if ranking else 'UNAVAILABLE','limitations':['Static candidates are not measured hot paths.','Elapsed duration is summed wall time, not CPU time.','Counter snapshots must use the same process epoch, build and operation definitions.','Source matching verifies current literal SQL only, not deployed binary equivalence.','VM steps optional; never substitute zero for missing values.']}
    activity=(f'Compared supplied runtime counters over {ranking[0]["seconds"]:.2f}s; no database query performed.' if ranking else 'No comparable runtime counter interval supplied; no database query or Rust modification performed.')
    lines=['# V10 Scout SQL instrumentation brief',f'Matched operations: {sum(o["status"]=="MATCHED" for o in ops)}/{len(ops)}',f'Measurement status: {d["measurement_status"]}',activity,'Instrument completed operation scope (prepare/bind/step/materialise), including errors. Use process-local bounded aggregate counters; no per-query logs or DB writes. Export monotonic_ns, process identity, counter epoch, build_id and cumulative counters. Calls count completed attempts; elapsed_ns includes same attempts; rows counts returned rows; vm_steps optional, null if unavailable. Keep metrics snapshots coherent. Do not change SQL or indexes until attribution is established.','Prioritise recurring reachable candidates; static rank alone does not prove reachability.']
    for o in [x for x in ops if x['status']=='MATCHED'][:10]:lines.append(f"{o['operation_id']} {o['file']}:{','.join(map(str,o['current_lines']))} {o['function']} flags={','.join(o['plan_flags']) or 'none'}\n  {o['sql'][:220]}")
    if ranking:
        lines.append('Measured ranking (summed wall ms per second, not CPU):')
        for r in ranking[:15]:lines.append(json.dumps(r,separators=(',',':')))
    if issues:lines.append(f'{len(issues)} measurement gaps; see evidence.json')
    a.out.mkdir(parents=True,exist_ok=True);out=pathlib.Path(tempfile.mkdtemp(prefix=datetime.datetime.now().strftime('sbe-diagnose-v10-%Y%m%d-%H%M%S-'),dir=a.out));(out/'evidence.json').write_text(json.dumps(d,indent=2));(out/'operation-manifest.json').write_text(json.dumps(ops,indent=2));(out/'repair-brief.txt').write_text('\n'.join(lines)+'\n');(out/'counter-contract.json').write_text(json.dumps({'schema':'sbe.sql.metrics.v1','workers':{'container-name':{'identity':'process-instance-id','epoch':'counter-reset-id','build_id':'deployed-build-id','monotonic_ns':0,'operations':{'operation-id':{'calls':0,'elapsed_ns':0,'rows':0,'vm_steps':None,'errors':0}}}}},indent=2));print('\n'.join(lines));print('Archive:',shutil.make_archive(str(out),'zip',out))
    return 0 if ops else 1
if __name__=='__main__':raise SystemExit(main())
