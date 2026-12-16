#!/usr/bin/env python3
"""Offline cross-service error packets. No runtime calls or source edits."""
import argparse, datetime as dt, hashlib, json, pathlib, re, tempfile, zipfile
import diagnose_error_packet as packet
import diagnose_v12 as base
from diagnose_method_context import mask
ROOT=pathlib.Path(__file__).resolve().parents[2]
GENERIC=set('contains get new clone len is_empty iter map collect as_ref default from into parse ok err unwrap expect insert remove read write send recv open close lock sleep timeout next push pop find filter first last join execute query query_row prepare'.split())
LIT=re.compile(r'"((?:\\.|[^"\\\n]){12,400})"')
TIME=re.compile(r'(?:Duration::from_(secs|millis)|from_(secs|millis))\s*\(\s*(\d+)\s*\)')
STATUS=re.compile(r'\bstatus\s+(\d{3})\b',re.I)

def literals(files):
    for file,(lines,spans,h) in files.items():
        if '/tests/' in file or file.endswith('_tests.rs'):continue
        for i,line in enumerate(lines,1):
            if line.lstrip().startswith('//'):continue
            for m in LIT.finditer(line):
                s=m[1].strip(); words=base.tokens(s)
                if len(words)>=3 and '{' not in s and '\\' not in s:
                    yield file,i,s,h

def rejection_matches(message,service,files):
    src=base.crate_for(service); msg=message.casefold(); status=STATUS.search(message); result=[]
    for f,i,s,h in literals(files):
        crate=f.split('/')[2]
        if crate==src or s.casefold() not in msg:continue
        # Exact literal anywhere in source, including returned error bodies, not just logging macros.
        lines,spans,_=files[f]; matches=[x for x in spans if x['body_start']<=i<=x['end']]
        if not matches:continue
        n=min(matches,key=lambda x:x['end']-x['start']);block=' '.join(lines[max(n['start']-1,i-8):min(n['end'],i+8)])
        rejection=bool(re.search(r'\b(?:StatusCode|Err|CONFLICT|BAD_REQUEST|UNAUTHORIZED|FORBIDDEN|NOT_FOUND|SERVICE_UNAVAILABLE)\b',block))
        if not rejection:continue
        status_match=bool(status and (status[1] in block or (status[1]=='409' and 'CONFLICT' in block)))
        result.append({**n,'file':f,'crate':crate,'test':False,'error_line':i,'literal':base.redact(s),'sha256':h,'status_match':status_match,'score':len(s)+30*status_match})
    result.sort(key=lambda x:(-x['score'],x['file'],x['error_line']))
    return result[:3]

def observed_intervals(related):
    out=[]
    for group in related:
        events=[]
        for e in group.get("events",[]):
            try:
                t=dt.datetime.fromisoformat(e["time"].replace("Z","+00:00"))
                if t.tzinfo is not None:events.append((t,e))
            except (KeyError,ValueError,TypeError,AttributeError):continue
        events.sort(key=lambda x:x[0])
        for (a,x),(b,y) in zip(events,events[1:]):
            if x.get("service")!=y.get("service"):
                out.append({"id_type":group.get("id_type"),"from":x.get("service"),"to":y.get("service"),"observed_gap_ms":(b-a).total_seconds()*1000,"meaning":"Log observation separation only"})
    return out[:20]

def timeouts(methods,files):
    out=[];seen=set()
    for n in methods:
        f=n['file']; item=files.get(f)
        if not item:continue
        lines=item[0]
        for i in range(n['start'],min(n['end'],len(lines))+1):
            for m in TIME.finditer(lines[i-1]):
                k=(f,i,m[0]);
                if k in seen:continue
                seen.add(k);out.append({'file':f,'line':i,'method':n['function'],'duration_ms':int(m[3])*(1000 if (m[1] or m[2])=='secs' else 1),'source':base.redact(lines[i-1])[:240]})
    return out[:20]

def routes_for(nodes,routes,links,files):
    out=[];seen=set()
    for n in nodes:
        item=files.get(n['file']);
        if not item:continue
        text='\n'.join(item[0][n['start']-1:n['end']]); strings=set(re.findall(r'"(/[^"\n]{2,200})"',text))
        for r in routes:
            if r['handler_hint']==n['function'] and r['crate']==n['crate']:kind='HANDLER_NAME_CANDIDATE'
            elif r['route'] in strings and r['crate']!=n['crate']:kind='EXACT_ROUTE_LITERAL_CANDIDATE'
            else:continue
            k=(r['file'],r['line'],kind)
            if k not in seen:out.append({**r,'match':kind,'from_method':n['function']});seen.add(k)
    return out[:15]

def enrich(data,root,limit=3,beads=False):
    gs=packet.merge(data['groups'])[:limit];crates=set(base.CRATES)
    print('[SOURCE] indexing bounded Rust methods and response literals',flush=True)
    defs,refs,files,cov=packet.source_index(root,crates);sites,routes,links,site_cov=base.index(root);out=[];cache={}
    for g in gs:
        msg=g['example']['message']; nodes=[];seen=set()
        # Prefer exact emitter matches; do not promote token-only matches.
        for c in base.attribute(g['example'],g['service'],sites):
            if c['match']=='TOKEN_OVERLAP' or c['crate']!=base.crate_for(g['service']):continue
            item=files.get(c['file']);
            if not item or item[2]!=c['source_sha256']:continue
            fs=[n for n in item[1] if n['body_start']<=c['line']<=n['end']]
            if fs:
                n=min(fs,key=lambda x:x['end']-x['start']); nodes.append(({**n,'file':c['file'],'crate':c['crate'],'test':False},c['line'],'EMITTER_CANDIDATE'));break
        for n in rejection_matches(msg,g['service'],files):nodes.append((n,n['error_line'],'SERVER_REJECTION_LITERAL_CANDIDATE'))
        methods=[];all_nodes=[]
        for n,i,kind in nodes[:3]:
            if packet.key(n) in seen:continue
            seen.add(packet.key(n));near=packet.neighbors(n,defs,refs,files)
            # Restrict generic method-name matches and cross-crate lexical edges.
            for k in ('callers','callees'):
                near[k]=[x for x in near[k] if x['function'] not in GENERIC and x['crate']==n['crate']]
            methods.append({**packet.snippet(n,i,files),'kind':kind,'error_line':i,**near});all_nodes.extend([n,*near['callers'],*near['callees']])
        related=[x for x in data.get('correlations',[]) if any(e.get('service')==g['service'] and packet.signature(e.get('signature',''))==g['signature'] for e in x.get('events',[]))][:5]
        hint=packet.bead_hint(g)
        if beads and hint and hint not in cache:cache[hint]=packet.bead_read(root,hint)
        out.append({'group':{k:v for k,v in g.items() if k!='source_candidates'},'methods':methods,'route_candidates':routes_for(all_nodes,routes,links,files),'timeout_literals':timeouts(all_nodes,files),'shared_id_evidence':related,'observed_intervals':observed_intervals(related),'bead_hint':hint,'bead':cache.get(hint,{'status':'NOT_REQUESTED'})})
    return {'version':'13','historical_report_time':data.get('time'),'coverage':data.get('coverage'),'source_coverage':cov,'packets':out,'limitations':'Exact literals and lexical routes are candidates, not deployed proof. Duration literals may be timeouts, retries or unrelated delays and are not measured latency or necessarily nested budgets. Shared IDs link observations, not delivery proof. No new runtime sampling.'}

def render(d,budget=24000):
    head=['# V13 cross-service repair packet',d['limitations']]; chunks=[]
    for p in d['packets']:
        g=p['group']; lines=[f"\n{g['level']} x{g['count']} {g['service']} | {g['signature']}",f"Observed {g.get('first')} .. {g.get('last')}; Bead {p['bead_hint']}"]
        # Put every source location before any long excerpts.
        for m in p['methods']:
            lines.append(f"Source: {m['kind']} {m['file']}:{m['error_line']} {m['function']}")
        for t in p['timeout_literals'][:8]:lines.append(f"Duration literal {t['duration_ms']}ms at {t['file']}:{t['line']} (timeout or other duration; verify call)")
        for t in p.get('observed_intervals',[])[:5]:lines.append(f"Shared-ID log gap {t['observed_gap_ms']:.3f}ms: {t['from']} -> {t['to']} (not transport latency)")
        for m in sorted(p['methods'],key=lambda m: m['kind']!='SERVER_REJECTION_LITERAL_CANDIDATE'):
            lines.append(f"{m['kind']} {m['file']}:{m['error_line']} {m['function']} L{m['start']}-{m['end']}")
            for label,ns in [('Method',[m]),('Caller',m['callers'][:1]),('Callee',m['callees'][:1])]:
                for n in ns:
                    lines.append(f"  {label}: {n['file']}:{n['start']} {n['function']}")
                    prev=None
                    for row in n['context'].get('lines',[]):
                        if prev is not None and row['line']!=prev+1:lines.append('    ... omitted ...')
                        lines.append(f"    {row['line']}: {row['text']}");prev=row['line']
                    if not n['context'].get('complete'):lines.append('    [bounded excerpt]')
            lines.append('  Test candidates: '+', '.join(dict.fromkeys(t['function'] for t in m['tests'])))
        if not p['methods']:lines.append('No strong source match; inspect detailed evidence.')
        for r in p['route_candidates']:lines.append(f"Route candidate {r['crate']} {r['route']} -> {r['handler_hint']} at {r['file']}:{r['line']}")
        for t in p['timeout_literals']:lines.append(f"Duration literal {t['duration_ms']}ms at {t['file']}:{t['line']} {t['method']}")
        lines.append(f"Shared-ID groups: {len(p['shared_id_evidence'])}")
        chunks.append(lines)
    per=max(500,(budget-sum(map(len,head))-200)//max(1,len(chunks)))
    for lines in chunks:
        used=0
        for l in lines:
            if used+len(l)+1>per:head.append('[Per-error context budget reached; see evidence.json]');break
            head.append(l);used+=len(l)+1
    return '\n'.join(head)+'\nFull evidence in evidence.json.\n'

def main():
    a=argparse.ArgumentParser(description=__doc__);a.add_argument('--current',required=True,type=pathlib.Path);a.add_argument('--root',type=pathlib.Path,default=ROOT);a.add_argument('--out',type=pathlib.Path,default=base.OUT);a.add_argument('--limit',type=int,default=3);a.add_argument('--beads',action='store_true');x=a.parse_args();d=enrich(packet.load(x.current),x.root,max(1,min(10,x.limit)),x.beads);x.out.mkdir(parents=True,exist_ok=True);p=pathlib.Path(tempfile.mkdtemp(prefix='sbe-diagnose-v13-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S')+'-',dir=x.out));(p/'repair-packet.txt').write_text(render(d));(p/'evidence.json').write_text(json.dumps(d,indent=2));z=p.with_suffix('.zip')
    with zipfile.ZipFile(z,'w',zipfile.ZIP_DEFLATED) as f:
        for q in p.iterdir():f.write(q,q.name)
    print(render(d));print('Archive:',z)
if __name__=='__main__':main()
