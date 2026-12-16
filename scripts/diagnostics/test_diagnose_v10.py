import unittest,tempfile,pathlib,copy
import diagnose_v10 as v
class V10(unittest.TestCase):
 def fixture(self):
  a={'schema':'sbe.sql.metrics.v1','workers':{'w':{'identity':'i','epoch':'e','build_id':'b','monotonic_ns':1,'operations':{'o':{'calls':1,'elapsed_ns':100,'rows':1,'vm_steps':None,'errors':0}}}}};b=copy.deepcopy(a);b['workers']['w']['monotonic_ns']+=10**9;b['workers']['w']['operations']['o'].update(calls=3,elapsed_ns=1000100);return a,b,[{'operation_id':'o','status':'MATCHED'}]
 def test_rate(self):
  a,b,o=self.fixture();r,e=v.compare(a,b,o);self.assertEqual(r[0]['calls_per_second'],2);self.assertEqual(r[0]['mean_ms'],.5);self.assertIsNone(r[0]['vm_steps_per_second']);self.assertFalse(e)
 def test_epoch(self):
  a,b,o=self.fixture();b['workers']['w']['epoch']='new';self.assertFalse(v.compare(a,b,o)[0])
 def test_reset(self):
  a,b,o=self.fixture();b['workers']['w']['operations']['o']['calls']=0;self.assertFalse(v.compare(a,b,o)[0])
 def test_unmapped(self):
  a,b,o=self.fixture();self.assertFalse(v.compare(a,b,[])[0])
 def test_missing_worker(self):
  a,b,o=self.fixture();b['workers']={};self.assertEqual(len(v.compare(a,b,o)[1]),1)
 def test_manifest(self):
  with tempfile.TemporaryDirectory() as d:
   root=pathlib.Path(d);f=v.v9.FILES[0];p=root/f;p.parent.mkdir(parents=True);t='fn foo() {\n let q = "SELECT 1";\n}';p.write_text(t);q=v.v9.extract(t,f)[0];q.update(rank=10,observations=[],locations=[q.copy()]);m=v.manifest({'ranked':[q]},root);self.assertEqual(m[0]['status'],'MATCHED');self.assertEqual(m[0]['current_lines'],[2]);p.write_text(t.replace('SELECT 1','SELECT 2'));self.assertEqual(v.manifest({'ranked':[q]},root)[0]['status'],'UNVERIFIED')
 def test_manifest_accepts_v10_operation_bundle(self):
  with tempfile.TemporaryDirectory() as d:
   root=pathlib.Path(d);f=v.v9.FILES[0];p=root/f;p.parent.mkdir(parents=True);t='fn foo() {\n let q = "SELECT 1";\n}';p.write_text(t);q=v.v9.extract(t,f)[0]
   op={'operation_id':'scout.sql.test','sql_id':q['id'],'file':f,'function':q['function'],'sql':q['sql']}
   result=v.manifest({'operations':[op]},root)
   self.assertEqual(result[0]['operation_id'],op['operation_id']);self.assertEqual(result[0]['status'],'MATCHED');self.assertEqual(result[0]['current_lines'],[2])
