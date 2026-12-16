"""One bounded investigation, reusing evidence. No automatic repairs or deletion."""
import argparse, collections, datetime as dt, hashlib, json, os, pathlib, shutil, signal, subprocess, sys, tempfile, time, zipfile
from diagnose_v5 import load_report, ranking, restart_delta, brief
from diagnose_v4 import MAP, regression
HERE=pathlib.Path(__file__).resolve().parent
ROOT=HERE.parents[1]
OUT=pathlib.Path('/mnt/c/Users/ronni/Downloads')
PRIORITY={'FAIL':0,'BLOCKED':1,'WARN':2,'UNKNOWN':3}

def save(p,d):p.write_text(json.dumps(d,indent=2))
def read(p):
    if p.stat().st_size>32_000_000:raise ValueError('evidence exceeds 32 MB')
    return json.loads(p.read_text())
def select_baseline(out,exclude):
    for p in sorted(out.glob('sbe-diagnose-*/report.json'),key=lambda p:p.stat().st_mtime_ns,reverse=True):
        if p.parent==exclude:continue
        try:
            d=load_report(p)
            if d.get('mode')=='all' and d.get('raw',{}).get('after'):return str(p),d
            # Prior broad collector had no mode field; require its characteristic adapter set.
            if not d.get('mode') and {'trading_health','financial_health','learning_readiness'} <= {x.get('code') for x in d['results']} and (p.parent/'resources.json').is_file():
                return str(p),load_health(p.parent)
        except (OSError,ValueError,KeyError):continue
    return None,None

def child(folder,name,args,deadline,cap):
    target=folder/name;target.mkdir(); log=target/'command-output.txt';start=time.monotonic(); remaining=min(cap,deadline-start)
    state={'step':name,'command':args,'status':'SKIPPED_BUDGET','exit':None}
    if remaining<2:return state,None
    print('[INVESTIGATE]',name,flush=True)
    with log.open('w') as f:
        try:
            p=subprocess.Popen([sys.executable,'-u',*args,'--out',str(target)],cwd=ROOT,stdout=f,stderr=subprocess.STDOUT,start_new_session=True)
            try:state['exit']=p.wait(timeout=remaining);state['status']='COMPLETED' if p.returncode in (0,1) else 'ERROR'
            except subprocess.TimeoutExpired:
                os.killpg(p.pid,signal.SIGTERM)
                try:p.wait(timeout=3)
                except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait()
                state['status']='TIMEOUT'
        except OSError as e:state['status']='ERROR';state['detail']=str(e)
    state['seconds']=round(time.monotonic()-start,2)
    dirs=[p for p in target.iterdir() if p.is_dir()]
    evidence=dirs[0] if len(dirs)==1 else None
    if state['status']=='COMPLETED' and not evidence:state['status']='NO_EVIDENCE'
    if evidence:state['evidence']=str(evidence.relative_to(folder))
    return state,evidence

def load_health(folder):
    r=load_report(folder/'report.json');r['mode']='all'
    p=folder/'resources.json'
    if p.exists():
        a,b=read(p);r['raw']={'before':a,'after':b}
    return r

def deployment_changes(old,new):
    a=old.get('raw',{}).get('after',{});b=new.get('raw',{}).get('after',{});rows=[]
    for name in sorted(a.keys()|b.keys()):
        x=a.get(name,{}).get('id','').split();y=b.get(name,{}).get('id','').split()
        if len(x)!=5 or len(y)!=5:status='UNKNOWN'
        elif x[1]!=y[1]:status='IMAGE_CHANGED'
        elif x[0]!=y[0]:status='CONTAINER_REPLACED'
        elif x!=y:status='PROCESS_CHANGED'
        else:continue
        rows.append({'service':name,'status':status,'before_image':x[1] if len(x)==5 else None,'after_image':y[1] if len(y)==5 else None})
    return rows

def choose_steps(r):
    codes={x['code'] for x in r.get('results',[]) if x.get('status')!='PASS'}
    return {'source':bool(codes & (set(MAP)|{'SCOUT_READ_AMPLIFICATION','RESOURCE_SAMPLE'})), 'errors':bool(codes), 'financial':bool(codes & {'financial_health','financial_reconciliation','trade_lifecycle'})}

def financial_packet(r):
    lines=['Financial evidence gaps — NOT a reconciliation result.']
    for x in r.get('results',[]):
        if x.get('code') in ('financial_health','financial_reconciliation','trade_lifecycle') and x.get('status')!='PASS':
            lines.append(f"{x['code']}: {x['status']} | {x['observed']}")
            if x.get('source'):lines.append('Contract candidate: '+x['source']+' | '+str(x.get('search','')))
    lines.append('Inspect existing adapter evidence first; verify snapshot identity, epoch, fill coverage and match paging. Missing contract evidence does not prove missing financial records. No reset or inferred reconciliation.')
    return '\n'.join(lines)+'\n'

def render(r,steps,folder,budget=16000):
    text=brief(r,MAP,ROOT)
    lines=['# SBE Diagnostics 1.4 — unified repair packet','Current observations, static candidates and historical errors have different evidence scopes. No operational acceptance inferred.',text]
    for s in steps:lines.append(f"STEP {s['step']}: {s['status']} (exit={s['exit']}) {s.get('evidence','')}")
    for x in r.get('deployment_changes',[])[:12]:lines.append(f"Deployment {x['service']}: {x['status']}")
    for name,limit in [('acceptance-summary.txt',2500),('message-summary.txt',1800),('condition-summary.txt',2800),('financial-evidence.txt',1800),('source-summary.txt',2800),('trace-summary.txt',3000),('error-summary.txt',1800)]:
        p=folder/name
        if p.exists():
            t=p.read_text();lines.append('\n'+name+'\n'+bounded(t,limit))
    return bounded('\n'.join(lines),budget)+'\nDetailed evidence retained in report.json and step directories.\n'

def bounded(text,limit):
    if len(text)<=limit:return text
    return text[:limit-65].rsplit('\n',1)[0]+'\n[Context budget reached; see detailed evidence.]'

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--seconds',type=int,default=30);p.add_argument('--budget',type=int,default=300);p.add_argument('--since',default='15m');p.add_argument('--tail',type=int,default=2000);p.add_argument('--current',type=pathlib.Path);p.add_argument('--errors-report',type=pathlib.Path);p.add_argument('--baseline',type=pathlib.Path);p.add_argument('--out',type=pathlib.Path,default=OUT);p.add_argument('--no-logs',action='store_true');p.add_argument('--messages',action='store_true',help='collect explicit message timing logs within remaining budget');p.add_argument('--offline',action='store_true');p.add_argument('--health-only',action='store_true');p.add_argument('--packet-chars',type=int,default=16000);a=p.parse_args()
    if not 5<=a.seconds<=300 or not 30<=a.budget<=900 or not 1<=a.tail<=10000:p.error('seconds 5–300, budget 30–900, tail 1–10000')
    if not 4000<=a.packet_chars<=32000:p.error('--packet-chars must be 4000–32000')
    if a.offline and not a.current:p.error('--offline requires --current')
    a.out.mkdir(parents=True,exist_ok=True);folder=pathlib.Path(tempfile.mkdtemp(prefix='sbe-diagnose-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S-'),dir=a.out));deadline=time.monotonic()+a.budget;steps=[]
    def run(name,args,cap):
        s,e=child(folder,name,args,deadline,cap);steps.append(s);return e if s['status']=='COMPLETED' else None
    def summary(name,source):
        if source and source.is_file():shutil.copyfile(source,folder/name)
    r={'mode':'all','results':[],'raw':{}}
    try:
        if a.current:
            r=load_report(a.current);r['mode']='all'
            if a.current.is_dir() and (a.current/'resources.json').exists():r=load_health(a.current)
            elif a.current.suffix=='.zip' and not r.get('raw'):
                with zipfile.ZipFile(a.current) as z:
                    if 'resources.json' in z.namelist() and z.getinfo('resources.json').file_size<32_000_000:
                        x,y=json.loads(z.read('resources.json'));r['raw']={'before':x,'after':y}
            steps.append({'step':'health','status':'REUSED','exit':None,'evidence':str(a.current)})
        else:
            e=run('health',[str(HERE/'diagnose.py'),'health-raw','--seconds',str(a.seconds)],min(a.budget, max(100,a.seconds+100)))
            if e:r=load_health(e)
            else:r['results'].append({'code':'HEALTH_COLLECTION','status':'BLOCKED','observed':'Health collection unavailable; see step output'})
        r.pop('comparison',None);r.pop('deployment_changes',None);r['version']='1.4.0';r['mode']='all';r['investigated_at']=dt.datetime.now(dt.timezone.utc).isoformat();r['scout_ranking']=ranking(r)
        bp,br=(str(a.baseline),load_report(a.baseline)) if a.baseline else select_baseline(a.out,folder)
        if br:
            r['comparison']={'baseline':bp,'resources':regression(br,r),'restarts':restart_delta(br,r)};r['deployment_changes']=deployment_changes(br,r)
        save(folder/'report.json',r);todo=choose_steps(r)
        if todo['financial']:(folder/'financial-evidence.txt').write_text(financial_packet(r))
        if not a.health_only:
            if todo['source']:
                e=run('source',[str(HERE/'diagnose.py'),'source','--current',str(folder/'report.json'),'--no-navigation'],55)
                if e:summary('source-summary.txt',e/'source-brief.txt')
            logs=a.errors_report
            if not logs and todo['errors'] and not a.no_logs and not a.offline:
                e=run('errors',[str(HERE/'diagnose_v12.py'),'--since',a.since,'--tail',str(a.tail)],85)
                if e:logs=e/'report.json';summary('error-summary.txt',e/'repair-brief.txt')
            if logs:
                # Explicit reused error reports retain their historical scope.
                r['error_report']=str(logs)
                from diagnose_v14 import load as load_errors, groups as error_groups
                error_data=load_errors(logs); gs=error_groups(error_data)
                r['error_group_count']=len(gs);r['error_occurrences']=sum(g.get('count',0) for g in gs if isinstance(g.get('count'),int))
                r['error_report_time']=error_data.get('time',error_data.get('historical_report_time'))
                if gs:r['results'].append({'code':'OBSERVED_ERROR_GROUPS','status':'WARN','observed':f'{len(gs)} historical/bounded log groups; see source and condition packets'})
            elif todo['errors']:steps.append({'step':'error-chain','status':'NOT_COLLECTED','exit':None})
            cause_input=a.current or folder
            e=run('conditions',[str(HERE/'diagnose_causes.py'),'--current',str(cause_input)]+(['--errors-report',str(logs)] if logs else [])+(['--offline'] if a.offline else []),40)
            if e:summary('condition-summary.txt',e/'repair-brief.txt')
            if logs:
                e=run('trace',[str(HERE/'diagnose_v13.py'),'--current',str(logs),'--limit','3'],55)
                if e:summary('trace-summary.txt',e/'repair-packet.txt')
            if a.messages:
                if a.offline:
                    if logs:
                        e=run('messages',[str(HERE/'diagnose_messages.py'),'--current',str(logs)],35)
                    else:e=None;steps.append({'step':'messages','status':'NOT_COLLECTED','exit':None})
                elif a.no_logs:e=None;steps.append({'step':'messages','status':'NOT_COLLECTED','exit':None})
                else:e=run('messages',[str(HERE/'diagnose_messages.py'),'--since',a.since,'--tail',str(a.tail)],60)
                if e:summary('message-summary.txt',e/'repair-brief.txt')
    except (OSError,ValueError,KeyError,TypeError,zipfile.BadZipFile) as e:
        r['results'].append({'code':'ORCHESTRATION','status':'BLOCKED','observed':str(e)[:300]})
    from diagnose_acceptance import evaluate, render as render_acceptance
    acceptance=evaluate(r);save(folder/'acceptance.json',acceptance);(folder/'acceptance-summary.txt').write_text(render_acceptance(acceptance))
    r['steps']=steps;r['mode']='all';r['version']='1.4.0';save(folder/'report.json',r)
    packet=render(r,steps,folder,a.packet_chars);(folder/'repair-packet.txt').write_text(packet)
    # One top-level archive; child ZIPs duplicate their extracted evidence and stay out of final archive.
    z=folder.with_suffix('.zip')
    with zipfile.ZipFile(z,'w',zipfile.ZIP_DEFLATED) as f:
        for q in sorted(folder.rglob('*')):
            if q.is_file() and not q.is_symlink() and q.suffix!='.zip':f.write(q,q.relative_to(folder))
    # Keep mixed financial/audit evidence; preview only. No implicit deletion.
    print(packet);print('Archive:',z);print('Packet:',folder/'repair-packet.txt')
    return int(not r['results'] or any(x.get('status')!='PASS' for x in r['results']) or any(s['status'] not in ('COMPLETED','REUSED') for s in steps))
if __name__=='__main__':raise SystemExit(main())
