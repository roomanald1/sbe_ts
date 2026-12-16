import unittest
from diagnose import compare, classify_worker, writes
class Tests(unittest.TestCase):
 def test_restart(self):
  self.assertEqual(compare({'x':{'id':'a'}},{'x':{'id':'b'}},'performance')[0]['status'],'UNKNOWN')
 def test_missing(self):
  self.assertIsNone(writes({}))
 def test_throttle(self):
  a={'id':'a','cpu':{'nr_periods':10,'nr_throttled':5}};b={'id':'a','cpu':{'nr_periods':20,'nr_throttled':14}}
  self.assertAlmostEqual(classify_worker(a,b,10),.9)
 def test_rate(self):
  a={'id':'a','at':1,'raw':{'io.stat':'8:0 wbytes=1000000'}};b={'id':'a','at':61,'raw':{'io.stat':'8:0 wbytes=601000000'}}
  r=compare({'x':a},{'x':b},'performance')[0];self.assertEqual(r['metrics']['write_MB_min'],600);self.assertEqual(r['status'],'WARN')
if __name__=='__main__':unittest.main()
