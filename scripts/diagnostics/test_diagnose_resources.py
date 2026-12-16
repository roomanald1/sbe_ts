import unittest
from diagnose_resources import parse_top, findings
class Resources(unittest.TestCase):
    def test_invalid(self): self.assertIsNone(parse_top('error'))
    def test_top(self):
        r=parse_top('PID PPID LWP NLWP %CPU TIME STAT WCHAN COMMAND\n1 0 1 2 0 00:00 S futex service\n1 0 2 2 0 00:00 R - tokio')
        self.assertEqual(len(r),2)
    def test_restart(self): self.assertEqual(findings('scout',{'id':'a'},{'id':'b'})[0]['code'],'PROCESS_IDENTITY_CHANGED')
    def test_missing(self): self.assertEqual(findings('scout',{}, {})[0]['status'],'UNKNOWN')
