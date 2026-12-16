import unittest,tempfile,json,zipfile
from pathlib import Path
from diagnose_v5 import *
class V5(unittest.TestCase):
 def test_rank(self):
  r={'results':[{'code':'PROCESS_SAMPLE','observed':n+': sample','metrics':{'syscr_per_second':v}} for n,v in [('scout-a',1),('scout-b',50)]]}
  self.assertEqual(ranking(r)[0]['worker'],'scout-b')
 def test_restart(self):
  def r(i,n):return {'raw':{'after':{'insights':{'id':i,'restarts':n}}}}
  self.assertEqual(restart_delta(r('a b 1 d 2',2),r('a b 3 e 4',4))[0]['restart_delta'],2)
  self.assertIsNone(restart_delta(r('a b 1 d 2',2),r('c b 3 e 4',4))[0]['restart_delta'])
 def test_discrepancy(self):
  a=[];add_audit_evidence(a,{'metrics':{'decisions_since_trade':1}},{'metrics':{'decisions_since_trade':9}},{'timestamp_ms':1},{'timestamp_ms':1},2,True,True)
  self.assertEqual(a[0]['code'],'AUDIT_PROGRESS_DISCREPANCY');self.assertIsNone(a[0]['metrics']['commit_rate'])
 def test_unstable(self):
  a=[];add_audit_evidence(a,{},{},{'timestamp_ms':1},{'timestamp_ms':2},2,False,False);self.assertIsNone(a[0]['metrics']['retained_event_advanced'])
 def test_zip(self):
  with tempfile.TemporaryDirectory() as d:
   p=Path(d)/'r.zip'
   with zipfile.ZipFile(p,'w') as z:z.writestr('report.json','{"results":[]}')
   self.assertEqual(load_report(p),{'results':[]})
 def test_metrics(self):
  self.assertEqual(json.loads(compact_metrics({'a':1})),{'a':1})
  self.assertIn('too large',compact_metrics({'a':'x'*1000}))
 def test_baseline(self):
  with tempfile.TemporaryDirectory() as d:
   p=Path(d)/'sbe-diagnose-v4-test';p.mkdir();(p/'report.json').write_text(json.dumps({'mode':'scouts','results':[],'raw':{'after':{'a':1}}}))
   self.assertEqual(baseline(d,'scouts',Path(d)/'current')[0],p/'report.json');self.assertEqual(baseline(d,'audit',Path(d)/'current'),(None,None))
