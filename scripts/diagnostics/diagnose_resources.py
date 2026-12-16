"""Bounded process/cgroup diagnostics; no shell loops per thread."""
import re

def parse_top(text):
    lines=text.strip().splitlines()
    if not lines or lines[0].split()[:4]!=['PID','PPID','LWP','NLWP']: return None
    rows=[]
    for line in lines[1:]:
        f=line.split(None,8)
        if len(f)!=9 or not all(v.isdigit() for v in f[:4]): return None
        rows.append(dict(pid=int(f[0]),ppid=int(f[1]),tid=int(f[2]),threads=int(f[3]),wait=f[7],name=f[8]))
    return rows or None

def counters(text):
    return {k:int(v) for k,v in re.findall(r'^([\w]+):?\s+(\d+)(?: kB)?$',text,re.M)}

def findings(name,a,b):
    def row(code,status,detail,**metrics): return dict(code=code,status=status,observed=name+': '+detail,metrics=metrics)
    if not a.get('id') or not b.get('id') or a.get('error') or b.get('error'):
        return [row('DIAGNOSTIC_PROBE_INVALID','UNKNOWN','missing resource sample')]
    if a['id']!=b['id']:
        return [row('PROCESS_IDENTITY_CHANGED','WARN','container/process restarted; rates invalid')]
    out=[]; elapsed=b['at']-a['at']; p=counters(b['raw'].get('process','')); io=counters(b['raw'].get('process_io','')); old=counters(a['raw'].get('process_io',''))
    top=b.get('top'); pid=b.get('host_pid'); app=[r for r in top or [] if r['pid']==pid]
    if not top or not app or p.get('Threads') is None:
        out.append(row('DIAGNOSTIC_PROBE_INVALID','UNKNOWN','process/thread evidence unavailable'))
    else:
        aux=len(top)-len(app); cg=b.get('pids'); gap=cg-len(top) if isinstance(cg,int) else None
        if (gap is not None and abs(gap)>10) or aux>5 or len(app)!=p['Threads']:
            out.append(row('PID_COUNT_MISMATCH','WARN','non-atomic cgroup and process counts differ or auxiliary tasks present',cgroup_pids=cg,listed_tasks=len(top),application_threads=len(app),proc_threads=p['Threads'],auxiliary_tasks=aux,gap=gap))
    rates={k+'_per_second':round((io[k]-old[k])/elapsed,2) for k in ('syscr','rchar','read_bytes','write_bytes') if elapsed>0 and k in io and k in old and io[k]>=old[k]}
    if 'scout' in name and rates.get('syscr_per_second',0)>=10000:
        out.append(row('SCOUT_READ_AMPLIFICATION','WARN','high logical read syscall rate; cause unverified',**rates))
    if 'scout' in name:
        x,y=a.get('cpu',{}),b.get('cpu',{}); valid=all(k in z for z in (x,y) for k in ('nr_periods','nr_throttled')); d=y['nr_periods']-x['nr_periods'] if valid else 0; t=y['nr_throttled']-x['nr_throttled'] if valid else 0
        if d>0 and .8<=t/d<=1:out.append(row('SCOUT_CPU_SATURATED','WARN','CPU quota frequently throttled',throttled_fraction=t/d,**rates))
    if 'insights' in name and b.get('limit') and p.get('RssAnon',0)*1024/b['limit']>=.75:
        out.append(row('INSIGHTS_ANON_MEMORY_PRESSURE','WARN','anonymous resident memory near container limit',anon_bytes=p['RssAnon']*1024,limit=b['limit'],swap_bytes=p.get('VmSwap',0)*1024))
    if any('swap' in r['wait'] for r in top or []):out.append(row('SWAP_BLOCKING','WARN','thread observed waiting on swap; sustained thrashing not established'))
    if b.get('restarts',0)>=3:out.append(row('SERVICE_RESTART_HISTORY','WARN','historical restarts; cadence not established',restarts=b['restarts']))
    out.append(row('PROCESS_SAMPLE','PASS' if top and app and p.get('Threads') is not None else 'UNKNOWN','process evidence only',**rates))
    return out
