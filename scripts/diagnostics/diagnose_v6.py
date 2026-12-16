"""Bounded lexical attribution; candidates are hypotheses, not sampled stacks."""
import hashlib, json, pathlib, re, subprocess, sys, tempfile

BASE='src/rust/'
STORE=BASE+'insights/src/signal_engine/store/'
AT=BASE+'auto_trader/src/auto_trader/'
SC=BASE+'strategy/src/'
FILES={
 'insights': [STORE+'signal_store_'+x+'.rs' for x in ('audit','routes','database','decision_quality','execution_quality','auto_trader_funnel')]+[STORE+'browser_rsocket.rs'],
 'audit': [AT+'api/http_routes.rs',AT+'fills_and_audit.rs',AT+'state.rs',STORE+'signal_store_audit.rs',STORE+'signal_store_database.rs'],
 'scouts':[SC+'scout_worker.rs',SC+'scouts/service.rs',SC+'worker_metrics.rs'],
 'persistence':[AT+'persistence.rs',BASE+'learning/src/lib.rs',STORE+'signal_store_database.rs'],
}
CODES={
 'INSIGHTS_ANON_MEMORY_PRESSURE':'insights','AUDIT_PROGRESS_DISCREPANCY':'audit','DURABLE_DECISION_STALE':'audit','AT_AUDIT_HEALTH':'audit','AUDIT_QUEUE_GROWTH':'audit','AUDIT_NEW_DROPS':'audit','SCOUT_READ_AMPLIFICATION':'scouts','SCOUT_CPU_SATURATED':'scouts',
}
RULES={
 'insights': [('large row cap',r'\b(?:50_000|100_000|50000|100000)\b',5),('blocking task',r'spawn_blocking',2),('materialisation',r'\.collect\s*::|\.collect\s*\(|read_to_end|\.push\(value\)|serde_json::from_slice',2),('historical SQL',r'SELECT[^\n]*(?:payload|auto_trader_audit)',3),('repeat scheduling',r'interval\(|sleep\(|from_secs\(15\)',2),('dashboard composition',r'signal_ui_snapshot|load_auto_trader_\w+audit',2)],
 'audit': [('audit transport',r'send_audit_write|store_execution_audit_until_saved|AuditBatch|audit_queue|audit_sender',3),('durable commit',r'\.commit\(|\.transaction\(|acknowledg|\.send\(',2),('decision gate',r'entries_paused|audit_dropped|coalesc|decision_audit',2),('retry',r'retry|backoff',1)],
 'scouts': [('database query',r'\.query(?:_map|_row)?\(|\.prepare\(|SELECT\s',3),('read or decode',r'read_to_end|read_to_string|File::open|Connection::open|serde_json::from_',3),('loop',r'\bloop\s*\{|\bwhile\b|\bfor\s+\w+\s+in\b',1),('polling',r'interval\(|sleep\(|retry|backoff',2),('proc metrics',r'/proc/|/sys/fs/cgroup',2)],
 'persistence':[('serialization',r'serde_json::to_|bincode::serialize|persist_normalized',3),('write',r'\.execute\(|\.commit\(|\.transaction\(|\.write_all\(',2),('loop',r'\bfor\s+\w+\s+in\b|\bloop\s*\{',1)],
}
FN=re.compile(r'^\s*(?:(?:pub(?:\([^)]*\))?|async|unsafe|const|default)\s+)*fn\s+([A-Za-z_]\w*)\s*(?:[<(])')
MAX_FILE=1_500_000

def groups(report):
    found={}
    for r in report.get('results',[]):
        if r.get('status') not in ('WARN','FAIL','BLOCKED'):continue
        code=r.get('code'); group=CODES.get(code)
        if code=='RESOURCE_SAMPLE':
            n=r.get('observed','').split(': ',1)[0]
            if 'insights' in n:group='insights'
            elif 'scout' in n:group='scouts'
            elif any(s in n for s in ('learning','auto-trader')) and (r.get('metrics',{}).get('write_MB_min') or 0)>=500:group='persistence'
        if group:found.setdefault(group,set()).add(code)
    return found

def scan_file(root, rel, group):
    p=root/rel
    if not p.is_file() or p.stat().st_size>MAX_FILE or not p.resolve().is_relative_to(root.resolve()):return [],None
    data=p.read_bytes();lines=data.decode(errors='replace').splitlines();digest=hashlib.sha256(data).hexdigest()
    starts=[(i,m.group(1)) for i,l in enumerate(lines) if (m:=FN.match(l))]
    candidates=[]
    for j,(start,name) in enumerate(starts):
        end=starts[j+1][0] if j+1<len(starts) else len(lines)
        # Lexical region, not AST function extent; cap long regions.
        end=min(end,start+400)
        if name.startswith('test_') or any('#[test]' in l or '#[tokio::test' in l for l in lines[max(0,start-4):start]):continue
        hits=[];score=0
        for label,pattern,weight in RULES[group]:
            matches=[(i+1,lines[i].strip()[:200]) for i in range(start,end) if re.search(pattern,lines[i]) and not lines[i].lstrip().startswith('//')]
            if matches:
                score+=weight+min(2,len(matches)-1);hits.append({'pattern':label,'count':len(matches),'examples':[{'line':n,'text':s} for n,s in matches[:2]]})
        if score>=4:candidates.append({'file':rel,'function':name,'line':start+1,'lexical_end':end,'score':score,'signals':hits,'confidence':'LEXICAL_CANDIDATE'})
    return candidates,digest

def navigate(root,c):
    tool=root/'scripts/agent/efficiency/symbol_lookup.py'
    if not tool.is_file():return {'status':'UNAVAILABLE'}
    crate=c['file'].split('/')[2]
    args=[sys.executable,str(tool),c['function'],'--crate',crate,'--callers','--context','2','--limit','5','--chars','2400']
    try:
        with tempfile.TemporaryFile() as f:
            p=subprocess.run(args,cwd=root,stdout=f,stderr=subprocess.STDOUT,timeout=8);f.seek(0);s=f.read(3001).decode(errors='replace')
        return {'status':'LEXICAL_REFERENCES' if p.returncode==0 else 'UNAVAILABLE','output':s[:3000],'truncated':len(s)>3000}
    except (OSError,subprocess.TimeoutExpired) as e:return {'status':'UNAVAILABLE','reason':str(e)[:200]}

def investigate(report,root,navigation=True):
    root=pathlib.Path(root);out={'method':'Bounded lexical source matching; no stack or SQL timing proof. Current working tree may differ from deployed image.','groups':{},'source_sha256':{}}
    for group,codes in sorted(groups(report).items()):
        cs=[];missing=[]
        for rel in FILES[group]:
            candidates,digest=scan_file(root,rel,group);cs.extend(candidates)
            if digest:out['source_sha256'][rel]=digest
            else:missing.append(rel)
        cs.sort(key=lambda c:(-c['score'],c['file'],c['line'])); chosen=cs[:8]
        if navigation and chosen:chosen[0]['navigation']=navigate(root,chosen[0])
        out['groups'][group]={'trigger_codes':sorted(codes),'candidates':chosen,'candidate_count':len(cs),'missing_files':missing}
    return out

def brief(data):
    lines=['# Source investigation V6',data['method']]
    for g,v in data['groups'].items():
        lines.append('\n'+g+' | '+', '.join(v['trigger_codes']))
        for c in v['candidates'][:3]:
            lines.append(f"{c['file']}:{c['line']} {c['function']} (lexical score {c['score']})")
            for signal in sorted(c['signals'],key=lambda s:-s['count'])[:3]:
                e=signal['examples'][0];lines.append(f"  L{e['line']} {signal['pattern']}: {e['text'][:115]}")
        if not v['candidates']:lines.append('No candidate found in bounded scope; not evidence of absence.')
        if v['missing_files']:lines.append(f"Missing/skipped files: {len(v['missing_files'])}")
    lines.append('\nFor behavioural test discovery, run the existing symbol_report.py for a selected candidate: python3 scripts/agent/efficiency/symbol_report.py FUNCTION --crate CRATE --limit 5 --chars 4000 --min-score 60. V5 known test filters remain in repair-brief.txt.')
    lines.append('\nVerify candidate code and deployed revision before changes. Existing navigation output and additional candidates: source-investigation.json.')
    return '\n'.join(lines)+'\n'
