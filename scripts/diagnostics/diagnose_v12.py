#!/usr/bin/env python3
"""Read-only bounded Docker log attribution and static communication map."""
import argparse, collections, concurrent.futures, datetime as dt, hashlib, json, pathlib, re, subprocess, tempfile, zipfile
from diagnose_method_context import spans, context
ROOT=pathlib.Path(__file__).resolve().parents[2]
OUT=pathlib.Path('/mnt/c/Users/ronni/Downloads')
LEVEL=re.compile(r'\b(ERROR|WARN(?:ING)?|FATAL|PANIC)\b',re.I)
ANSI=re.compile(r'\x1b\[[0-9;]*m')
STAMP=re.compile(r'^\s*(\d{4}-\d\d-\d\dT\S+)\s+')
FN=re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+(\w+)')
LOG=re.compile(r'\b(?:error|warn|info|debug|trace|event|panic|bail|anyhow|ensure|eprintln|println)!\s*\(')
LITERAL=re.compile(r'"((?:\\.|[^"\\]){4,800})"')
URL=re.compile(r'(?:https?|wss?|tcp)://[A-Za-z0-9_.:-]+(?:/[A-Za-z0-9_./:{}?&=%-]*)?')
ROUTE=re.compile(r'\.route\s*\(\s*"([^"\n]+)"\s*,\s*(?:\w+\s*\(\s*)?(\w+)')
ID=re.compile(r'\b(decision_id|order_id|assignment_id|request_id|event_id|trace_id|position_id|correlation_id|fill_id)\s*[=:]\s*["\']?([A-Za-z0-9_.:-]{6,160})')
SECRET=re.compile(r'(?i)(authorization|api[_-]?key|access[_-]?token|password|secret|bearer)(\s*[:=]\s*|\s+)[^\s,;]+')
CRATES=('auto_trader','insights','strategy','learning','paper_exchange','position_management','feed_handlers','binance_feed')
def redact(s):return SECRET.sub(r'\1\2[REDACTED]',s)
def normalize(s):
    s=ID.sub(lambda m:m[1]+'=<id>',redact(s.lower()));s=re.sub(r'\b[0-9a-f]{8}-[0-9a-f-]{27,}\b|\b[0-9a-f]{16,}\b','<id>',s);s=re.sub(r'\b\d{5,}\b','<n>',s);return re.sub(r'\s+',' ',s).strip()[:600]
def parse(line):
    line=ANSI.sub('',line).strip(); m=STAMP.match(line); stamp=m[1] if m else None; msg=line[m.end():] if m else line
    fields={}; location=None
    try:
        j=json.loads(msg)
        if isinstance(j,dict):
            fields=j.get('fields',{});fields=fields if isinstance(fields,dict) else {}; level=str(j.get('level','')).upper();message=str(fields.get('message',j.get('message','')));stamp=stamp or j.get('timestamp');location={'file':j.get('filename'),'line':j.get('line_number'),'target':j.get('target')}; ids={k:str(v) for k,v in {**j,**fields}.items() if k in ('decision_id','order_id','assignment_id','request_id','event_id','trace_id','position_id','correlation_id','fill_id') and isinstance(v,(str,int))};msg=message
        else:return None
    except (ValueError,TypeError):
        m=LEVEL.search(msg); level=m[1].upper() if m else ('PANIC' if 'panicked at' in msg else 'ERROR' if re.search(r'\b(?:failed|timed out|timeout|connection refused|database is locked|unavailable)\b',msg,re.I) else '')
        ids=dict(ID.findall(msg));msg=msg[m.end():].strip() if m and m.start()==0 else msg
    if level not in ('ERROR','WARN','WARNING','FATAL','PANIC'):return None
    return {'time':stamp,'level':'WARN' if level=='WARNING' else level,'message':redact(msg)[:1200],'signature':normalize(msg),'ids':{k:hashlib.sha256(v.encode()).hexdigest()[:20] for k,v in ids.items()},'location':location,'severity_basis':'structured' if location is not None else 'text heuristic'}
def command(args,limit=2_000_000,timeout=20):
    try:
        with tempfile.TemporaryFile() as f:
            p=subprocess.run(args,stdout=f,stderr=subprocess.STDOUT,timeout=timeout);n=f.tell();f.seek(max(0,n-limit));b=f.read(limit)
        return {'ok':p.returncode==0,'exit':p.returncode,'truncated':n>limit,'text':b.decode(errors='replace')}
    except (OSError,subprocess.TimeoutExpired) as e:return {'ok':False,'error':str(e),'text':'','truncated':False}
def identity(c):
    r=command(['docker','inspect','--format','{{.Id}} {{.Image}} {{.State.StartedAt}} {{.RestartCount}}',c],4096);return r['text'].strip() if r['ok'] else None
def collect(c,since,tail):
    before=identity(c);r=command(['docker','logs','--timestamps','--since',since,'--tail',str(tail),c]);after=identity(c);lines=r.pop('text').splitlines();events=[e for l in lines if (e:=parse(l))] if r['ok'] else []
    return {'service':c,'identity_before':before,'identity_after':after,'identity_stable':bool(before and before==after),'coverage':{**r,'lines':len(lines),'tail_limit':tail,'possibly_tail_limited':len(lines)>=tail},'events':events}
def crate_for(service):
    s=service.replace('_','-');return next((c for c in CRATES if c.replace('_','-') in s),None)
def tokens(s):return set(re.findall(r'[a-z][a-z_]{3,}',s.lower()))-{'error','warn','failed','failure','with','from','this','that','message','could','unable','request','response','received'}
def index(root):
    sites=[];routes=[];links=[];coverage={};root=root.resolve()
    for crate in CRATES:
        base=root/'src/rust'/crate/'src';count=size=skipped=0
        for p in sorted(base.rglob('*.rs')):
            if not p.resolve().is_relative_to(root) or any(x in p.parts for x in ('target','vendor','sbe_out')):continue
            n=p.stat().st_size
            if count>=700 or size+n>32_000_000 or n>2_000_000:skipped+=1;continue
            count+=1;size+=n;rel=str(p.relative_to(root));text=p.read_text(errors='replace');lines=text.splitlines();fn=None;source_hash=hashlib.sha256(text.encode()).hexdigest()
            for i,l in enumerate(lines):
                if m:=FN.match(l):fn=(m[1],i+1)
                if LOG.search(l) and not p.stem.endswith('_tests') and '/tests/' not in rel:
                    block='\n'.join(lines[i:i+12]);block=block[LOG.search(block).end():];block=block.split(');',1)[0]
                    for literal in LITERAL.findall(block):
                        if len(tokens(literal))>=2:sites.append({'crate':crate,'file':rel,'line':i+1,'function':fn[0] if fn else None,'function_start_hint':fn[1] if fn else None,'literal':redact(literal),'excerpt':redact(' '.join(lines[i:i+4]))[:300], 'context_start':max(1,i-3),'context_end':min(len(lines),i+9),'context':[redact(x)[:240] for x in lines[max(0,i-4):i+9]],'source_sha256':source_hash})
                for u in URL.findall(l):links.append({'crate':crate,'file':rel,'line':i+1,'endpoint':redact(u.split('?',1)[0]),'destination_hint':crate_for(u),'function':fn[0] if fn else None})
            for m in ROUTE.finditer(text):routes.append({'crate':crate,'file':rel,'line':text.count('\n',0,m.start())+1,'route':m[1],'handler_hint':m[2]})
        coverage[crate]={'files':count,'bytes':size,'skipped':skipped}
    return sites,routes,links,coverage
def attribute(event,service,sites):
    msg=event['message'];words=tokens(msg);crate=crate_for(service);result=[];loc=event.get('location') or {};locfile=str(loc.get('file') or '').replace('\\','/');locline=loc.get('line')
    for s in sites:
        literal=re.split(r'\{[^}]*\}',s['literal'])[0].strip(); common=words & tokens(s['literal']);exact=len(literal)>=12 and literal.lower() in msg.lower()
        location_match=bool(locfile and isinstance(locline,int) and (s['file']==locfile or s['file'].endswith('/'+locfile) or locfile.endswith('/'+s['file'])) and s['context_start']<=locline<=s['context_end'] and (not crate or crate==s['crate']))
        if not location_match and not exact and (len(common)<3 or len(common)/max(1,len(tokens(s['literal'])))<.55):continue
        score=(30 if location_match else 0)+(15 if exact else 0)+len(common)+(5 if crate==s['crate'] else 0)
        result.append({**s,'score':score,'match':'EMITTED_LOCATION_CANDIDATE' if location_match else 'LITERAL_PREFIX' if exact else 'TOKEN_OVERLAP'})
    result.sort(key=lambda s:(-s['score'],s['file'],s['line']));unique={};
    for r in result:unique.setdefault((r['file'],r['line']),r)
    return list(unique.values())[:3]
def groups(samples,sites):
    out={};correlations=collections.defaultdict(list)
    for sample in samples:
        for e in sample['events']:
            k=(sample['service'],e['level'],e['signature']);g=out.setdefault(k,{'service':k[0],'level':k[1],'signature':k[2],'count':0,'heuristic_count':0,'first':e['time'],'last':e['time'],'example':e,'source_candidates':[]});g['count']+=1;g['heuristic_count']+=int(e.get('severity_basis')=='text heuristic');g['last']=e['time']
            for typ,value in e['ids'].items():
                if len(correlations[(typ,value)])<20:correlations[(typ,value)].append({'service':k[0],'time':e['time'],'level':k[1],'signature':k[2]})
    ordered=sorted(out.values(),key=lambda g:(g['level']=='WARN',-g['count'],g['service']))
    for g in ordered[:100]:g['source_candidates']=attribute(g['example'],g['service'],sites)
    return ordered,[{'id_type':k[0],'id_hash':k[1],'events':v} for k,v in correlations.items() if len({x['service'] for x in v})>1][:100]
def attach_method_context(groups,root):
    cache={}
    for g in groups[:100]:
        for c in g['source_candidates']:
            file=c['file']
            if file not in cache:
                p=root/file
                try:
                    text=p.read_text(errors='replace'); cache[file]=(text.splitlines(),spans(text),hashlib.sha256(text.encode()).hexdigest())
                except OSError:cache[file]=None
            item=cache[file]
            if item is None or item[2]!=c['source_sha256']:
                c['method_context']={'status':'UNKNOWN','reason':'Source missing or changed since indexing'};continue
            mc=context(item[0],item[1],c['line'],redact);c['method_context']=mc
            if mc['status']=='LEXICAL_SPAN':c['function']=mc['function']
            else:c['function']=None

def method_brief(data):
    lines=['# Method context — lexical spans, not runtime root-cause proof.','Full small methods; bounded signature, failing branch and tail for larger methods.']
    seen=set(); budget=24000
    for g in data['groups'][:15]:
        for c in g['source_candidates'][:2]:
            m=c.get('method_context',{});key=(c['file'],c['line'])
            if key in seen:continue
            seen.add(key)
            chunk=[f"\n{c['file']}:{c['line']} | {c['match']} | {g['signature'][:180]}"]
            if m.get('status')!='LEXICAL_SPAN':chunk.append('Unknown enclosing method: '+m.get('reason','unavailable'))
            else:
                chunk.append(f"{m['function']} L{m['start']}-{m['end']} complete={m['complete']} omitted_lines={m['omitted_lines']}")
                prev=None
                for row in m['lines']:
                    if prev is not None and row['line']!=prev+1:chunk.append('  ... omitted ...')
                    chunk.append(f"{row['line']:5} {'>>' if row['line']==c['line'] else '  '} {row['text']}");prev=row['line']
            block='\n'.join(chunk)
            if len(block)>budget:lines.append('Brief budget reached; additional method context in report.json.');return '\n'.join(lines)+'\n'
            lines.append(block);budget-=len(block)
    return '\n'.join(lines)+'\n'

def brief(data):
    lines=['# V11/V12 error and communication brief','Counts are observed bounded log lines, not complete event totals. Source matches are lexical working-tree candidates, not deployed proof.']
    for s in data['coverage']:
        if not s['identity_stable'] or not s['coverage']['ok'] or s['coverage']['possibly_tail_limited'] or s['coverage']['truncated']:lines.append(f"Coverage warning: {s['service']} {s['coverage']}; identity stable={s['identity_stable']}")
    if data['log_requested'] and not data['log_containers_collected']:lines.append('UNKNOWN: no container logs collected.')
    for g in data['groups'][:15]:
        lines.append(f"\n{g['level']} x{g['count']} {g['service']} | {g['signature'][:220]}")
        lines.append(f"  Observed {g['first']} .. {g['last']}; text-classified lines={g['heuristic_count']}")
        if g['example'].get('location'):lines.append('  Emitted location: '+str(g['example']['location']))
        for c in g['source_candidates'][:2]:lines.append(f"  {c['match']} {c['file']}:{c['line']} fn≈{c['function']} (context L{c['context_start']}-{c['context_end']}) | {c['excerpt'][:150]}")
        for c in g['source_candidates'][:2]:
            m=c.get('method_context',{})
            if m.get('status')=='LEXICAL_SPAN':lines.append(f"    Method {m['function']} L{m['start']}-{m['end']} ({m['line_count']} lines; complete={m['complete']}); see method-context.txt")
        if not g['source_candidates']:lines.append('  No indexed source match; do not infer cause.')
    lines.append(f"\nCross-service matching error IDs: {len(data['correlations'])}. Shared IDs are correlation, not causation or transport latency.")
    lines.append('Full code excerpts and source hashes are retained in report.json; the containing function name is a lexical hint.')
    lines.append(f"Static topology: {len(data['routes'])} route declarations, {len(data['links'])} literal endpoint references. Not proof of live traffic. Full evidence in report.json.")
    for a,b in data.get('communication_hypotheses',[])[:15]:lines.append(f'  Static endpoint hint: {a} -> {b}')
    return '\n'.join(lines)+'\n'
def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--root',type=pathlib.Path,default=ROOT);p.add_argument('--out',type=pathlib.Path,default=OUT);p.add_argument('--since',default='15m');p.add_argument('--tail',type=int,default=3000);p.add_argument('--container',action='append');p.add_argument('--topology-only',action='store_true');a=p.parse_args();a.tail=max(1,min(a.tail,10000));a.out.mkdir(parents=True,exist_ok=True)
    print('[SOURCE] indexing bounded Rust log sites and routes',flush=True);sites,routes,links,source_coverage=index(a.root);samples=[]
    if not a.topology_only:
        names=a.container
        if not names:
            r=command(['docker','ps','-a','--format','{{.Names}}'],100_000);names=[x for x in r['text'].splitlines() if x.startswith('sbe-system-')] if r['ok'] else []
        if not names:print('[WARN] no containers discovered; log coverage unavailable',flush=True)
        print(f'[LOGS] {len(names)} containers; bounded tails',flush=True)
        with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:samples=list(pool.map(lambda c:collect(c,a.since,a.tail),names[:100]))
    gs,cs=groups(samples,sites);attach_method_context(gs,a.root);data={'version':'12.1','time':dt.datetime.now(dt.timezone.utc).isoformat(),'source_coverage':source_coverage,'coverage':[ {k:v for k,v in s.items() if k!='events'} for s in samples],'groups':gs,'correlations':cs,'routes':routes,'links':links,'log_requested':not a.topology_only,'log_containers_collected':sum(s['coverage']['ok'] for s in samples)}
    data['communication_hypotheses']=sorted({(x['crate'],x['destination_hint']) for x in links if x['destination_hint'] and x['destination_hint']!=x['crate']})
    b=brief(data);d=pathlib.Path(tempfile.mkdtemp(prefix='sbe-diagnose-v12-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S')+'-',dir=a.out));(d/'repair-brief.txt').write_text(b);(d/'method-context.txt').write_text(method_brief(data));(d/'report.json').write_text(json.dumps(data,indent=2));z=d.with_suffix('.zip')
    with zipfile.ZipFile(z,'w',zipfile.ZIP_DEFLATED) as f:
        for path in d.iterdir():f.write(path,path.name)
    print(b);print('Archive:',z)
    return 1 if gs or (not a.topology_only and (not samples or any(not s['coverage']['ok'] or not s['identity_stable'] or s['coverage']['possibly_tail_limited'] or s['coverage']['truncated'] for s in samples))) else 0
if __name__=='__main__':raise SystemExit(main())
