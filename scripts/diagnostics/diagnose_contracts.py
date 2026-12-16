"""Interpret explicit diagnostic contracts; never infer acceptance from exit status."""
import json
from pathlib import Path

def decode(text):
    obj=json.loads(text)
    if not isinstance(obj,dict): raise ValueError('expected object')
    if 'preview' in obj and 'evidence' in obj:
        p=Path(obj['evidence']).resolve()
        if p.parent != (Path.home()/'.cache/sbe-diagnostics').resolve() or p.stat().st_size>16_000_000:
            raise ValueError('evidence outside bounded cache')
        obj=json.loads(p.read_text())
    return obj.get('result',obj)

def interpret(obj):
    reasons=[]
    def visit(x):
        if not isinstance(x,dict): return
        for key in ('error','reason'):
            if isinstance(x.get(key),str): reasons.append(x[key])
        for key in ('blockers',):
            if isinstance(x.get(key),list): reasons.extend(v for v in x[key] if isinstance(v,str))
        for k,v in x.items():
            if isinstance(v,dict) and k not in ('observations','evidence'): visit(v)
        for v in x.get('sources',[]) if isinstance(x.get('sources'),list) else []:
            if isinstance(v,dict) and v.get('status')=='BLOCKED': reasons.append(f"{v.get('service')}/{v.get('endpoint')}: {v.get('error','unavailable')}")
    visit(obj)
    status='BLOCKED' if obj.get('status')=='BLOCKED' or str(obj.get('analysis_status','')).startswith('BLOCKED') or reasons else 'UNKNOWN'
    return status,'; '.join(dict.fromkeys(reasons))[:700] or 'Collected evidence; acceptance not evaluated'

def audit_status(body):
    if not isinstance(body,dict): return 'UNKNOWN','Invalid status shape'
    healthy=body.get('audit_healthy'); latch=body.get('audit_failure_latched')
    if healthy is False or latch is True: return 'FAIL','AutoTrader audit persistence unhealthy or latched'
    if healthy is True and latch is False: return 'PASS','Audit health point check only'
    return 'UNKNOWN','Audit health fields missing'
