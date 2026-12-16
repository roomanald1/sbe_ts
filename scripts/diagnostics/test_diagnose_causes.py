import unittest
from diagnose_causes import run,render
class Causes(unittest.TestCase):
 def test_pause(self):
  r=run({},status={'status':'COLLECTED','body':{'enabled':True,'entries_paused':True}});self.assertEqual(r['findings'][1]['result'],'FAIL');self.assertEqual(r['findings'][2]['result'],'UNKNOWN')
 def test_no_evidence(self):
  self.assertNotIn('PASS',run({})['counts'])
 def test_group_queue(self):
  g={'service':'scout','count':4,'example':{'message':'Learning Scout Evaluate durable queue saturated: pending_bytes=123'}};r=run({'report.json':{'groups':[g,g]}});x=next(x for x in r['findings'] if x['rule']=='SCOUT_QUEUE');self.assertEqual(x['observations']['count'],8);self.assertEqual(x['upstream_cause'],'UNKNOWN');self.assertEqual(x['observations']['metrics']['pending_bytes'],123)
 def test_mark_symbol(self):
  r=run({'report.json':{'groups':[{'service':'pm','count':1,'example':{'message':'No fresh market mark for BTC-USDT'}}]}});self.assertTrue(any(x['subject']=='pm / BTC-USDT' for x in r['findings']))
 def test_financial_not_loss(self):
  r=run({'financial_reconciliation.txt':{'result':{'atomic_snapshot':False,'snapshot_id':None,'position_management_epoch_validation':{'blockers':['missing epoch']}}}});self.assertTrue(any(x['condition']=='missing epoch' and x['result']=='BLOCKED' for x in r['findings']));self.assertNotIn('FAIL',r['counts'])
 def test_stale(self):
  r=run({'report.json':{'groups':[{'example':{'message':'Strategy decision is stale'},'count':2}]}});self.assertTrue(any(x['rule']=='STALE_DECISION' and x['result']=='OBSERVED' for x in r['findings']))
 def test_archive_scope(self):
  r=run({'report.json':{'results':[{'code':'AT_AUDIT_HEALTH','status':'FAIL','metrics':{'entries_paused':True}}]}});self.assertEqual(r['findings'][1]['scope'],'ARCHIVED_HEALTH');self.assertIn('AUDIT_GATE',render(r))
 def test_profile_unknown(self):
  r=run({'report.json':{'groups':[{'service':'sbe-system-strategy-live-foo-1','example':{'message':'Strategy or profile is no longer enabled'}}]}},status={'status':'COLLECTED','body':{'enabled':True,'strategies':['foo']}});self.assertTrue(any(x['condition']=='parameters_match' and x['result']=='UNKNOWN' for x in r['findings']))
