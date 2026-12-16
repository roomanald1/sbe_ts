import unittest, tempfile, pathlib, sqlite3, subprocess, sys, json
import diagnose_v9 as v
class V9(unittest.TestCase):
 def test_fingerprint(self):
  self.assertTrue(v.fingerprint({'syscr_per_second':100,'rchar_per_second':409600})['page_like_4096'])
  self.assertIsNone(v.fingerprint({'syscr_per_second':0,'rchar_per_second':0}))
 def test_extract(self):
  q=v.extract('fn worker() {\n let a = "SELECT x FROM t \\\n WHERE x = ?1";\n let b = r#"SELECT y FROM t"#;\n let c = "SELECT {} FROM t";\n}', 'x.rs')
  self.assertEqual(len(q),2); self.assertEqual(q[0]['function'],'worker');self.assertEqual(q[0]['sql'],'SELECT x FROM t WHERE x = ?1')
 def test_probe(self):
  with tempfile.TemporaryDirectory() as d:
   p=pathlib.Path(d)/'test.sqlite'; c=sqlite3.connect(p);c.execute('create table t(x integer,y text)');c.execute('create index ix on t(x)');c.execute('insert into t values(1,"a")');c.commit();c.close()
   data={'path':str(p),'queries':[{'id':'a','sql':'SELECT y FROM t WHERE x=?1'},{'id':'b','sql':'SELECT y FROM t ORDER BY y'},{'id':'c','sql':'SELECT z FROM absent'}]}
   r=subprocess.run([sys.executable,'-c',v.PROBE],input=json.dumps(data),capture_output=True,text=True,check=True);o=json.loads(r.stdout)
   self.assertEqual(o['status'],'OBSERVED');self.assertEqual(len(o['plans'][0]['variants']),2);self.assertIn('SEARCH',str(o['plans'][0]));self.assertIn('TEMP B-TREE',str(o['plans'][1]));self.assertIn('error',o['plans'][2]['variants'][0]);self.assertEqual(sqlite3.connect(p).execute('select count(*) from t').fetchone()[0],1)
 def test_rank(self):
  q=[{'id':'x','source_rank':2}];w=[{'status':'OBSERVED','container':'a','database':{'plans':[{'id':'x','variants':[{'binding':'null','plan':[[0,0,0,'SCAN t']]}]}]}}];self.assertEqual(v.rank(q,w)[0]['rank'],6)
 def test_paths(self):
  self.assertTrue(v.DB.fullmatch('/data/workers/foo.sqlite'));self.assertFalse(v.DB.fullmatch('/data/workers/../foo.sqlite'))
