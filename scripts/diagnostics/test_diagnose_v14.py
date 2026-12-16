import unittest
from diagnose_v14 import investigate
class V14(unittest.TestCase):
    def data(self,msg='Strategy or profile is no longer enabled'):
        return {'packets':[{'group':{'service':'sbe-system-strategy-live-risk-adjusted-monthly-momentum-1','example':{'message':msg},'count':29}}]}
    def run_rule(self,body):return investigate(self.data(),{'status':'COLLECTED','body':body})['investigations'][0]
    def test_current_disabled(self):
        x=self.run_rule({'enabled':False,'strategies':[]});self.assertEqual(x['current_failed_conditions'],['global_enabled','strategy_member']);self.assertEqual(x['historical_cause'],'UNKNOWN')
    def test_current_enabled(self):
        x=self.run_rule({'enabled':True,'strategies':['risk-adjusted-monthly-momentum']});self.assertEqual([c['result'] for c in x['checks']],['PASS','PASS','UNKNOWN','UNKNOWN'])
    def test_missing(self):self.assertTrue(all(c['result']=='UNKNOWN' for c in self.run_rule({})['checks']))
    def test_wrong_type(self):self.assertEqual(self.run_rule({'enabled':1,'strategies':'risk-adjusted-monthly-momentum'})['checks'][0]['result'],'UNKNOWN')
    def test_audit(self):
        x=investigate(self.data('audit persistence unavailable'),{'status':'COLLECTED','body':{'audit_healthy':True,'audit_failure_latched':True}})['investigations'][0];self.assertEqual(x['current_failed_conditions'],['audit_not_latched']);self.assertEqual(x['historical_cause'],'UNKNOWN')
    def test_unmatched(self):self.assertEqual(investigate(self.data('other'),{})['matched_count'],0)
    def test_probe_failure(self):self.assertEqual(investigate(self.data(),{'status':'BLOCKED','body':{'enabled':False}})['investigations'][0]['checks'][0]['result'],'UNKNOWN')
