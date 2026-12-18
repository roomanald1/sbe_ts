import unittest
from unittest.mock import patch
from diagnose import compare, classify_worker, insights_memory_sample, writes
class Tests(unittest.TestCase):
 def test_restart(self):
  self.assertEqual(compare({'x':{'id':'a'}},{'x':{'id':'b'}},'performance')[0]['status'],'UNKNOWN')
 def test_missing(self):
  self.assertIsNone(writes({}))
 def test_throttle(self):
  a={'id':'a','cpu':{'nr_periods':10,'nr_throttled':5}};b={'id':'a','cpu':{'nr_periods':20,'nr_throttled':14}}
  self.assertAlmostEqual(classify_worker(a,b,10),.9)
 def test_insights_application_memory_metrics_are_carried_with_resource_sample(self):
  app={'schemaVersion':1,'signalWriter':{'records':12,'compressedBytes':900}}
  a={'id':'a','at':1,'raw':{'io.stat':'8:0 wbytes=1'},'memory':100,'limit':1000,'pids':1,'app_memory':app}
  b={'id':'a','at':2,'raw':{'io.stat':'8:0 wbytes=2'},'memory':200,'limit':1000,'pids':1,'app_memory':app}
  row=compare({'sbe-system-insights-1':a},{'sbe-system-insights-1':b},'insights')[0]
  self.assertEqual(row['metrics']['application_memory'],app)
 def test_insights_memory_sample_uses_existing_read_only_queue_metrics_endpoint(self):
  class Response:
   def __enter__(self): return self
   def __exit__(self,*args): return None
   def read(self,limit): return b'[{"queue":"insights_runtime_state","engines":2}]'
  with patch('urllib.request.urlopen',return_value=Response()) as urlopen:
   self.assertEqual(insights_memory_sample()[0]['engines'],2)
   urlopen.assert_called_once_with('http://127.0.0.1:11004/internal/queue-metrics',timeout=3)
 def test_rate(self):
  a={'id':'a','at':1,'raw':{'io.stat':'8:0 wbytes=1000000'}};b={'id':'a','at':61,'raw':{'io.stat':'8:0 wbytes=601000000'}}
  r=compare({'x':a},{'x':b},'performance')[0];self.assertEqual(r['metrics']['write_MB_min'],600);self.assertEqual(r['status'],'WARN')
if __name__=='__main__':unittest.main()
