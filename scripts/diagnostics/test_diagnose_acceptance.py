import unittest
from diagnose_acceptance import evaluate,render
class Acceptance(unittest.TestCase):
 def gate(self,d,key):return next(g for p in d['packages'] for g in p['gates'] if g['gate']==key)
 def test_empty(self):
  d=evaluate({});self.assertEqual(len(d['packages']),7);self.assertEqual(d['status'],'NOT_ACCEPTED');self.assertNotIn('PASS_SAMPLE',render(d).splitlines()[3:])
 def test_audit(self):
  d=evaluate({'results':[{'code':'AT_AUDIT_HEALTH','status':'FAIL','metrics':{'enabled':True,'entries_paused':True}}]});self.assertEqual(d['packages'][0]['status'],'FAIL');self.assertEqual(self.gate(d,'entry-admission')['status'],'FAIL')
 def test_audit_pass_point(self):
  d=evaluate({'results':[{'code':'AT_AUDIT_HEALTH','status':'PASS'}]});self.assertEqual(self.gate(d,'audit-health-point')['status'],'PASS_SAMPLE');self.assertNotEqual(d['packages'][0]['status'],'PASS')
 def test_finance(self):
  d=evaluate({'results':[{'code':'financial_health','status':'BLOCKED'}]});self.assertEqual(self.gate(d,'financial-reconciliation')['status'],'BLOCKED')
 def test_short_sample(self):
  n='sbe-system-insights-1';a={'id':'x','at':1,'memory':90,'limit':100};b={**a,'at':31};d=evaluate({'raw':{'before':{n:a},'after':{n:b}}});self.assertEqual(self.gate(d,'insights-memory')['status'],'FAIL');self.assertEqual(self.gate(d,'24h-observation')['status'],'UNVERIFIED')
 def test_restart(self):
  n='sbe-system-insights-1';a={'id':'x','at':1,'memory':90,'limit':100};b={**a,'id':'y','at':31};d=evaluate({'raw':{'before':{n:a},'after':{n:b}}});self.assertEqual(self.gate(d,'insights-memory')['status'],'UNVERIFIED')
 def test_scout(self):
  n='sbe-system-strategy-scout-test-1';a={'id':'x','at':1,'raw':{'process_io':'syscr: 0'},'cpu':{'nr_periods':0,'nr_throttled':0}};b={**a,'at':11,'raw':{'process_io':'syscr: 20000'},'cpu':{'nr_periods':10,'nr_throttled':10}};d=evaluate({'raw':{'before':{n:a},'after':{n:b}}});self.assertEqual(self.gate(d,'logical_reads_s')['status'],'WARN');self.assertEqual(d['scout_metrics'][0]['logical_reads_s'],2000)
 def test_counter_reset(self):
  n='sbe-system-strategy-scout-test-1';a={'id':'x','at':1,'raw':{'process_io':'syscr: 100'}};b={**a,'at':11,'raw':{'process_io':'syscr: 0'}};d=evaluate({'raw':{'before':{n:a},'after':{n:b}}});self.assertIsNone(d['scout_metrics'][0]['logical_reads_s'])
