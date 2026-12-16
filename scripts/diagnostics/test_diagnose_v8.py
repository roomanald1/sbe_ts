import unittest
import diagnose_v8 as v
class V8(unittest.TestCase):
    def test_startup(self):
        self.assertEqual(v.classify({'function':'load_scout_state','caller_chains':[]})[0],'STARTUP_OR_SETUP_CANDIDATE')
    def test_ambiguous(self):
        k,p=v.classify({'function':'respond','caller_chains':[[{'function':'poll_news_feed','ambiguous_target':True}]]});self.assertEqual(p,[]);self.assertEqual(k,'REQUEST_OR_ROUTE_CANDIDATE')
    def test_recurring(self):
        self.assertEqual(v.classify({'function':'execute_and_persist','caller_chains':[[{'function':'run_learning_scout_subscription','ambiguous_target':False}]]})[0],'RECURRING_CANDIDATE')
    def test_sql(self):
        self.assertEqual(len(v.sql_plans({'queries':[{'function':'f','plan':{'exit':0,'output':'SCAN table','error':''}},{'plan':{'exit':1,'output':'bad'}}]})),1)
    def test_attribution(self):
        x=v.attribution([{'valid':True,'identity_before':'x','identity_after':'x','observations':{'READ':2143},'read_targets':{'db':2092}}]);self.assertEqual(x[0]['targets'][0]['share_of_read_observations'],.9762)
    def test_counter_identity(self):
        self.assertEqual(v.counter_delta({'identity':'a'},{'identity':'b'})['status'],'UNKNOWN')
    def test_counter(self):
        a={'identity':'a','monotonic_seconds':2,'counters':{'committed_unique':5,'dropped':9}};b={'identity':'a','monotonic_seconds':4,'counters':{'committed_unique':11,'dropped':1}};r=v.counter_delta(a,b);self.assertEqual(r['counters']['committed_unique']['per_second'],3);self.assertNotIn('dropped',r['counters'])
    def test_thread_parse(self):
        s='THREAD 8\n8 (tokio worker) '+ ' '.join(['R']+['0']*10+['10','20']+['0']*6+['99'])+'\nsyscr: 100\n';r=v.parse_threads(s);self.assertEqual(r['8']['starttime'],99);self.assertEqual(r['8']['cpu_ticks'],30)
    def test_thread_delta(self):
        a={'8':{'starttime':1,'syscr':10},'9':{'starttime':2,'syscr':0}};b={'8':{'starttime':1,'syscr':30},'9':{'starttime':3,'syscr':100}};self.assertEqual(v.thread_delta(a,b,2),[{'tid':'8','syscr_per_second':10.0}])
    def test_no_runtime_confirmation(self):
        d={'groups':{'scouts':{'candidates':[{'function':'execute','file':'x','score':1,'caller_chains':[]}]}}};v.enrich(d,[],[]);self.assertFalse(d['groups']['scouts']['candidates'][0]['runtime_function_confirmed'])
