"""Conservative report/package retention. Dry run unless --apply. No service or database actions."""
import argparse, collections, hashlib, json, pathlib, re, time, zipfile
D=pathlib.Path('/mnt/c/Users/ronni/Downloads')
REPORT=re.compile(r'^sbe-(?:diagnose(?:-v\d+)?|error-packet)-(\d{8}-\d{6})-[A-Za-z0-9_\-]+\.zip$')
PACKAGE=re.compile(r'^sbe-diagnose-(?:v\d+(?:-v\d+|-method-context|-error-packets)?|\d+\.\d+\.\d+)\.zip$')
# Protect mixed/system/financial/audit evidence; only explicit low-risk report modes are eligible.
SAFE={'quick','scouts','performance','workers','source','compare','repair'}
def report_mode(p):
    try:
        with zipfile.ZipFile(p) as z:
            for n in ('report.json','evidence.json','packet.json'):
                if n in z.namelist() and z.getinfo(n).file_size<=20_000_000:
                    d=json.loads(z.read(n)); mode=d.get('mode')
                    if mode in SAFE and (mode not in {'source','compare','repair'} or d.get('raw',{}).get('source_mode') in {'scouts','quick','workers','performance'}):return mode
                    return None
    except (OSError,ValueError,zipfile.BadZipFile,AttributeError):pass
    return None

def plan(root,keep=(),reports=False,packages=False,grace=600,now=None):
    now=time.time() if now is None else now; groups=collections.defaultdict(list); protected=[]; pins={pathlib.Path(x).resolve() for x in keep}
    for p in root.iterdir():
        if p.is_symlink() or not p.is_file():continue
        if REPORT.fullmatch(p.name) and reports:
            mode=report_mode(p)
            if not mode:protected.append((p,'unknown or potentially financial/audit evidence'));continue
            groups['report:'+mode].append(p)
        elif PACKAGE.fullmatch(p.name) and packages:
            # Never prune a package without validating that it really contains diagnostics.
            try:
                with zipfile.ZipFile(p) as z:
                    if not any(n.startswith('scripts/diagnostics/') and n.endswith('.py') for n in z.namelist()):continue
            except (OSError,zipfile.BadZipFile):continue
            groups['package'].append(p)
    remove=[]
    for kind,items in sorted(groups.items()):
        items.sort(key=lambda p:(p.stat().st_mtime_ns,p.name),reverse=True)
        for i,p in enumerate(items):
            if i<2 or p.resolve() in pins or p.with_suffix('.keep').exists() or pathlib.Path(str(p)+'.keep').exists() or now-p.stat().st_mtime<grace:protected.append((p,kind+' retained/pinned/recent'))
            else:remove.append((p,kind))
    return remove,protected

def main():
    a=argparse.ArgumentParser(description=__doc__);a.add_argument('--out',type=pathlib.Path,default=D);a.add_argument('--reports',action='store_true');a.add_argument('--packages',action='store_true');a.add_argument('--keep',action='append',default=[]);a.add_argument('--apply',action='store_true');x=a.parse_args()
    if not (x.reports or x.packages):x.reports=True
    # Package removal is explicit and requires a verified full local release + previous backup.
    if x.packages:
        marker=pathlib.Path(__file__).with_name('VERSION'); backup=pathlib.Path.home()/'sbe_recovery/diagnostics-previous.zip'
        if not marker.is_file() or not backup.is_file() or not zipfile.is_zipfile(backup):a.error('Install validated full release and create previous backup first')
    rm,keep=plan(x.out,x.keep,x.reports,x.packages)
    print('APPLY' if x.apply else 'DRY RUN', '| archive files only; extracted evidence directories retained')
    for p,why in keep:print('KEEP',p.name,why)
    for p,why in rm:
        print('REMOVE' if x.apply else 'WOULD REMOVE',p.name,why)
        if x.apply:
            if p.is_symlink() or not p.is_file():raise RuntimeError('Path changed: '+str(p))
            p.unlink()
    print(f'{len(rm)} eligible archives; {len(keep)} protected/retained. No databases or source files touched.')
    return 0
if __name__=='__main__':raise SystemExit(main())
