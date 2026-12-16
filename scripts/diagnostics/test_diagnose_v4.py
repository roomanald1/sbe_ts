import unittest,time
from diagnose_v4 import audit_delta, regression, brief, valid_sample_duration
class V4(unittest.TestCase):
    def test_sample_duration_supports_long_acceptance_windows(self):
        self.assertTrue(valid_sample_duration(630))
        self.assertFalse(valid_sample_duration(4))
        self.assertFalse(valid_sample_duration(901))
    def test_growth(self):
        a={'metrics':{'decision_audit_queue_depth':10,'audit_dropped_events':2}};b={'metrics':{'decision_audit_queue_depth':20,'audit_dropped_events':3}}
        rows=audit_delta(a,b,{}, {'timestamp_ms':int(time.time()*1000)},10,True)
        self.assertIn('AUDIT_NEW_DROPS',[r['code'] for r in rows]);self.assertIn('AUDIT_QUEUE_GROWTH',[r['code'] for r in rows])
    def test_restart(self):
        rows=audit_delta({'metrics':{'audit_dropped_events':1}},{'metrics':{'audit_dropped_events':9}},{},{},10,False)
        self.assertNotIn('AUDIT_NEW_DROPS',[r['code'] for r in rows])
    def test_missing(self):
        self.assertEqual(audit_delta({}, {}, {}, {}, 10,True)[-1]['status'],'BLOCKED')
    def test_regression(self):
        def report(x):return {'results':[{'code':'RESOURCE_SAMPLE','observed':'insights: sample','metrics':{'memory_pct':x}}]}
        self.assertEqual(regression(report(99),report(50))[0]['metrics']['memory_pct']['delta'],-49)
    def test_brief(self):
        self.assertIn('AUDIT_QUEUE_GROWTH',brief({'results':[{'code':'AUDIT_QUEUE_GROWTH','status':'WARN','observed':'test'}]}))
