import unittest
from diagnose_contracts import interpret,audit_status
class Contracts(unittest.TestCase):
 def test_blocked(self):
  self.assertEqual(interpret({'status':'COLLECTED','analysis_status':'BLOCKED_PENDING_CONTRACT_MAPPING','reason':'mapping'})[0],'BLOCKED')
 def test_provisional(self):
  self.assertEqual(interpret({'status':'PROVISIONAL','acceptance':'NOT_EVALUATED'})[0],'UNKNOWN')
 def test_latch(self):
  self.assertEqual(audit_status({'audit_healthy':True,'audit_failure_latched':True})[0],'FAIL')
 def test_missing(self):
  self.assertEqual(audit_status({})[0],'UNKNOWN')
 def test_nested(self):
  self.assertIn('missing FX',interpret({'financial_reconciliation':{'blockers':['missing FX']}})[1])
