"""Bounded lexical Rust function spans; not a compiler or macro expansion."""
import bisect,re
# Preserve offsets and newlines, including raw strings and nested block comments.
TOKEN=re.compile(r'//[^\n]*|/\*|(?:br|r)(?P<hash>\#{0,255})"|(?:b)?"(?:\\.|[^"\\])*"|(?:b)?\'(?:\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)|[^\'\\\n])\'',re.S)
FN=re.compile(r'(?m)^[ \t]*(?:pub(?:\([^\n)]*\))?\s+)?(?:(?:async|const|unsafe|default)\s+)*fn\s+(\w+)\b')
def mask(text):
    parts=[]; pos=0
    while m:=TOKEN.search(text,pos):
        parts.append(text[pos:m.start()]);end=m.end()
        if m.group()=='/*':
            depth=1
            while depth:
                q=re.search(r'/\*|\*/',text[end:])
                if not q:end=len(text);break
                end+=q.end();depth+=1 if q.group()=='/*' else -1
        elif m.group('hash') is not None:
            marker='"'+m.group('hash'); found=text.find(marker,end);end=len(text) if found<0 else found+len(marker)
        parts.append(re.sub(r'[^\n]',' ',text[m.start():end]));pos=end
    parts.append(text[pos:]);return ''.join(parts)
def spans(text):
    clean=mask(text);starts=[0]+[m.end() for m in re.finditer('\n',text)]; stack=[];ends={}
    for m in re.finditer(r'[{}]',clean):
        if m.group()=='{':stack.append(m.start())
        elif stack:ends[stack.pop()]=m.start()
    out=[]
    for m in FN.finditer(clean):
        # Ignore braces in parameter/array expressions; ambiguous generic const
        # expressions remain a limitation of lexical analysis.
        par=br=0; opening=None
        for i in range(m.end(),min(len(clean),m.end()+16000)):
            c=clean[i]
            if c=='(':par+=1
            elif c==')':par-=1
            elif c=='[':br+=1
            elif c==']':br-=1
            elif par==0 and br==0:
                if c==';' or c=='}':break
                if c=='{':opening=i;break
        if opening not in ends:continue
        out.append({'function':m[1],'start':bisect.bisect_right(starts,m.start()),'body_start':bisect.bisect_right(starts,opening),'end':bisect.bisect_right(starts,ends[opening])})
    return out

def context(lines,functions,line,redact=lambda s:s,max_lines=90,max_chars=6000):
    matches=[f for f in functions if f['body_start']<=line<=f['end']]
    if not matches:return {'status':'UNKNOWN','reason':'No enclosing lexical function span'}
    f=min(matches,key=lambda x:x['end']-x['start']);start,end=f['start'],f['end'];n=end-start+1
    # Complete small functions, otherwise signature + failing branch + tail.
    selected=list(range(start,end+1)) if n<=max_lines else sorted(set(range(start,min(end+1,start+14)))|set(range(max(start,line-30),min(end+1,line+31)))|set(range(max(start,end-9),end+1)))
    result=[];used=0
    for i in selected:
        s=redact(lines[i-1]);s=s[:700]+(' [line clipped]' if len(s)>700 else '')
        if used+len(s)>max_chars:break
        result.append({'line':i,'text':s});used+=len(s)
    complete=len(result)==n and all(not x['text'].endswith(' [line clipped]') for x in result)
    return {'status':'LEXICAL_SPAN','function':f['function'],'start':start,'end':end,'body_start':f['body_start'],'line_count':n,'complete':complete,'omitted_lines':n-len(result),'lines':result}
