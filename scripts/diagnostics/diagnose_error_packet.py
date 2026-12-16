#!/usr/bin/env python3
"""Offline bounded error investigation packets; no runtime queries or source edits."""
import argparse, collections, datetime as dt, hashlib, json, pathlib, re, subprocess, tempfile, zipfile
import diagnose_v12 as base
from diagnose_method_context import spans, mask, context
ROOT=pathlib.Path(__file__).resolve().parents[2]
CALL=re.compile(r'\b([A-Za-z_]\w*)\s*\(')
PREFIX=re.compile(r'^(?:(?:\d{1,2}:\d\d:\d\d(?:\.\d+)?\s*(?:[ap]m)?|<n>\.\d+|\d{4}-\d\d-\d\dT\S+)\s*)+',re.I)

def signature(s):
    return re.sub(r'^(?:error|warning|warn)\s*[: ]\s*','',PREFIX.sub('',s).strip(),flags=re.I)

def merge(groups):
    out={}
    for g in groups:
        k=(g['service'],g['level'],signature(g['signature']));old=out.get(k)
        if old is None:
            out[k]={**g,'signature':k[2],'source_candidates':list(g.get('source_candidates',[]))};continue
        old['count']+=g['count'];old['heuristic_count']=old.get('heuristic_count',0)+g.get('heuristic_count',0)
        times=[x for x in [old.get('first'),g.get('first')] if x];old['first']=min(times) if times else None
        times=[x for x in [old.get('last'),g.get('last')] if x];old['last']=max(times) if times else None
        seen={(c['file'],c['line']) for c in old['source_candidates']}
        old['source_candidates'] += [c for c in g.get('source_candidates',[]) if (c['file'],c['line']) not in seen]
    return sorted(out.values(),key=lambda g:(g['level']=='WARN',-g['count'],g['service'],g['signature']))

def load(path):
    if path.is_dir():path=path/'report.json'
    if path.suffix=='.zip':
        with zipfile.ZipFile(path) as z:
            i=z.getinfo('report.json')
            if i.file_size>64_000_000:raise ValueError('Report exceeds 64 MB cap')
            return json.loads(z.read(i))
    if path.stat().st_size>64_000_000:raise ValueError('Report exceeds cap')
    return json.loads(path.read_text())

def source_index(root,crates):
    defs=collections.defaultdict(list);refs=collections.defaultdict(list);files={};coverage={}
    for crate in sorted(crates):
        count=used=skipped=0
        for p in sorted((root/'src/rust'/crate/'src').rglob('*.rs')):
            if not p.resolve().is_relative_to(root.resolve()) or any(x in p.parts for x in ('target','vendor','sbe_out')):continue
            n=p.stat().st_size
            if count>=500 or used+n>24_000_000 or n>2_000_000:skipped+=1;continue
            text=p.read_text(errors='replace'); lines=text.splitlines();clean=mask(text).splitlines();rel=str(p.relative_to(root));fs=spans(text);count+=1;used+=n
            files[rel]=(lines,fs,hashlib.sha256(text.encode()).hexdigest())
            for f in fs:
                attrs=' '.join(lines[max(0,f['start']-5):f['start']-1]);test=bool(re.search(r'#\[(?:tokio::)?test\b',attrs)) or '/tests/' in rel or p.stem.endswith('_tests')
                node={**f,'file':rel,'crate':crate,'test':test};defs[f['function']].append(node)
                for i in range(f['body_start'],f['end']+1):
                    for m in CALL.finditer(clean[i-1]):
                        if m[1]!=f['function']:refs[m[1]].append((node,i))
        coverage[crate]={'files':count,'bytes':used,'skipped':skipped}
    return defs,refs,files,coverage

def key(n):return n['file'],n['start']
def resolve(name,owner,defs):
    nodes=[n for n in defs.get(name,[]) if not n['test']];same=[n for n in nodes if n['file']==owner['file']];crate=[n for n in nodes if n['crate']==owner['crate']]
    return same if len(same)==1 else crate if len(crate)==1 else nodes if len(nodes)==1 else []

def snippet(n,line,files):
    lines,fs,h=files[n['file']];return {**n,'sha256':h,'context':context(lines,fs,line,base.redact,max_lines=45,max_chars=2300)}

def neighbors(node,defs,refs,files):
    name=node['function'];callers=[];tests=[];down=[];seen=set()
    for n,i in refs.get(name,[]):
        if key(n) in seen or key(n)==key(node):continue
        if n['test']:
            if n['crate']==node['crate']:tests.append({**n,'call_line':i});seen.add(key(n))
        elif len(resolve(name,n,defs))==1 and key(resolve(name,n,defs)[0])==key(node):
            callers.append((n,i));seen.add(key(n))
    callers.sort(key=lambda x:(x[0]['file']!=node['file'],x[0]['file'],x[1]))
    lines,_,_=files[node['file']];clean=mask('\n'.join(lines[node['body_start']-1:node['end']])).splitlines();seen=set()
    for j,l in enumerate(clean,node['body_start']):
        for m in CALL.finditer(l):
            for n in resolve(m[1],node,defs):
                if key(n)==key(node) or key(n) in seen:continue
                seen.add(key(n));down.append((n,j))
    # Prefer nearby same-crate concrete calls, not generic unresolved names.
    down.sort(key=lambda x:(x[0]['crate']!=node['crate'],x[0]['file']!=node['file'],x[1]))
    return {'callers':[dict(snippet(n,i,files),call_line=i) for n,i in callers[:2]],'callees':[dict(snippet(n,n['body_start'],files),call_line=i) for n,i in down[:2]],'tests':tests[:5],'caller_count':len(callers),'callee_count':len(down)}

def bead_hint(g):
    s=g['signature'].lower()
    if 'audit' in s:return 'sbe_ts-aczk'
    if 'scout' in g['service']:return 'sbe_ts-tcc0.3'
    if 'decision' in s:return 'sbe_ts-tcc0.4'
    return None

def bead_read(root,id):
    try:
        p=subprocess.run(['bd','show',id,'--json'],cwd=root,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,timeout=5)
        if p.returncode or len(p.stdout)>200_000:return {'status':'UNAVAILABLE'}
        d=json.loads(p.stdout);d=d[0] if isinstance(d,list) and d else d
        if not isinstance(d,dict):return {'status':'UNAVAILABLE'}
        return {'status':'COLLECTED',**{k:base.redact(str(d[k]))[:800] for k in ('id','title','status','notes') if k in d}}
    except (OSError,ValueError,subprocess.TimeoutExpired):return {'status':'UNAVAILABLE'}

def investigate(data,root,limit=5,beads=False):
    gs=merge(data['groups']);selected=gs[:limit];crates={c for g in selected if (c:=base.crate_for(g['service']))};crates.update(('auto_trader','insights','strategy'))
    print('[SOURCE] indexing selected crates for bounded method links',flush=True)
    defs,refs,files,coverage=source_index(root,crates);sites,_,_,site_cov=base.index(root);packets=[];cache={}
    for g in selected:
        # Reattribute against current source, preserving historical match status separately.
        candidates=base.attribute(g['example'],g['service'],sites)
        # Nested downstream error strings can identify a rejection site in another crate.
        exact=[]
        message=g['example']['message'].lower()
        for s in sites:
            literal=re.split(r'\{[^}]*\}',s['literal'])[0].strip().lower()
            if len(literal)>=18 and literal in message and s['crate']!=base.crate_for(g['service']):exact.append({**s,'match':'DOWNSTREAM_LITERAL_CANDIDATE','score':len(literal)})
        exact.sort(key=lambda x:-x['score']); picks=candidates[:2]+exact[:1];methods=[];seen=set()
        for c in picks:
            item=files.get(c['file'])
            if not item or item[2]!=c['source_sha256']:continue
            matches=[f for f in item[1] if f['body_start']<=c['line']<=f['end']]
            if not matches:continue
            f=min(matches,key=lambda x:x['end']-x['start']);node={**f,'file':c['file'],'crate':c['crate'],'test':False}
            if key(node) in seen:continue
            seen.add(key(node));methods.append({**snippet(node,c['line'],files),'error_line':c['line'],'match':c['match'],**neighbors(node,defs,refs,files)})
        related=[x for x in data.get('correlations',[]) if any(e.get('service')==g['service'] and signature(e.get('signature',''))==g['signature'] for e in x.get('events',[]))][:3]
        hint=bead_hint(g)
        if beads and hint and hint not in cache:cache[hint]=bead_read(root,hint)
        packets.append({'group':{k:v for k,v in g.items() if k!='source_candidates'},'methods':methods,'shared_id_evidence':related,'bead_hint':hint,'bead':cache.get(hint,{'status':'NOT_REQUESTED'})})
    return {'version':'12.2','historical_report_time':data.get('time'),'groups_before':len(data['groups']),'groups_after':len(gs),'coverage':data.get('coverage'),'source_coverage':coverage,'log_site_coverage':site_cov,'packets':packets,'limitations':'Working-tree lexical candidates, not deployed reachability or causation. Related IDs only; no timing causality inferred.'}

def render(data,budget=24000):
    out=['# Error investigation packet V12.2',data['limitations'],f"Groups {data['groups_before']} -> {data['groups_after']} after embedded timestamp normalisation."]
    def add(s):
        if sum(map(len,out))+len(s)+len(out)<budget-100:out.append(s);return True
        return False
    for p in data['packets']:
        g=p['group'];add(f"\n{g['level']} x{g['count']} {g['service']} | {g['signature']}\nObserved {g.get('first')} .. {g.get('last')} | Bead hint {p['bead_hint']}")
        for m in p['methods']:
            add(f"{m['match']} {m['file']}:{m['error_line']} {m['function']} L{m['start']}-{m['end']}")
            for label,nodes in [('Method',[m]),('Caller',m['callers']),('Callee',m['callees'])]:
                for n in nodes:
                    add(f"  {label}: {n['file']}:{n['start']} {n['function']}")
                    prev=None
                    for l in n['context'].get('lines',[]):
                        if prev is not None and l['line']!=prev+1:add('    ... omitted ...')
                        if not add(f"    {l['line']}: {l['text']}"):break
                        prev=l['line']
                    if not n['context'].get('complete'):add('    [bounded excerpt; full method not shown]')
            add('  Direct lexical test references: '+', '.join(t['function'] for t in m['tests']) if m['tests'] else '  Direct lexical test references: none found')
        add(f"Shared-ID related error groups: {len(p['shared_id_evidence'])}; Beads: {p['bead']}")
    out.append('\nAdditional context and evidence in packet.json. Missing matches are not evidence of absence.')
    return '\n'.join(out)+'\n'

def main():
    a=argparse.ArgumentParser(description=__doc__);a.add_argument('--current',required=True,type=pathlib.Path);a.add_argument('--root',type=pathlib.Path,default=ROOT);a.add_argument('--out',type=pathlib.Path,default=base.OUT);a.add_argument('--limit',type=int,default=5);a.add_argument('--beads',action='store_true');args=a.parse_args();data=investigate(load(args.current),args.root,max(1,min(10,args.limit)),args.beads);args.out.mkdir(parents=True,exist_ok=True);d=pathlib.Path(tempfile.mkdtemp(prefix='sbe-error-packet-'+dt.datetime.now().strftime('%Y%m%d-%H%M%S')+'-',dir=args.out));(d/'repair-packet.txt').write_text(render(data));(d/'packet.json').write_text(json.dumps(data,indent=2));z=d.with_suffix('.zip');
    with zipfile.ZipFile(z,'w',zipfile.ZIP_DEFLATED) as f:
        for p in d.iterdir():f.write(p,p.name)
    print('Groups:',data['groups_before'],'->',data['groups_after']);print('Packets:',len(data['packets']));print('Archive:',z)
if __name__=='__main__':main()
