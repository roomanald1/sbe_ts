"""Stable public CLI; legacy implementations remain import-compatible."""
import pathlib, subprocess, sys
HERE=pathlib.Path(__file__).resolve().parent
ROUTES={'acceptance':('diagnose_acceptance.py',[]),'messages':('diagnose_messages.py',[]),'all':('diagnose_orchestrator.py',[]),'errors':('diagnose_v12.py',[]),'topology':('diagnose_v12.py',['--topology-only']), 'error-packet':('diagnose_error_packet.py',[]),'trace':('diagnose_v13.py',[]),'root-cause':('diagnose_causes.py',[]),'profile':('diagnose_v8.py',['profile']),'attribute':('diagnose_v8.py',['source']),'sqlite':('diagnose_v9.py',[]),'sql-metrics':('diagnose_v10.py',[]),'cleanup':('diagnose_cleanup.py',[])}
LEGACY='health-raw pipeline financial trade workers performance funnel learning regression explain quick insights audit scouts compare repair source'.split()
def dispatch(argv):
    if not argv or argv[0] in ('--help','-h'):
        print('Diagnostics '+(HERE/'VERSION').read_text().strip()+'\nUsage: diagnose.py MODE [options]\nModes: '+', '.join(LEGACY+list(ROUTES)+['version','test','capabilities'])+'\nEach mode supports --help. See CAPABILITIES.md.');return 0
    mode,*rest=argv
    if mode=='version':print((HERE/'VERSION').read_text().strip());return 0
    if mode=='capabilities':print((HERE/'CAPABILITIES.md').read_text());return 0
    if mode=='test':return subprocess.call([sys.executable,'-m','unittest','discover','-s',str(HERE),'-p','test_diagnose*.py',*rest])
    if mode in ROUTES:
        file,extra=ROUTES[mode];return subprocess.call([sys.executable,'-u',str(HERE/file),*extra,*rest])
    return None
