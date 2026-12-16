import pathlib,tempfile,unittest
import diagnose_v7 as v
class V7(unittest.TestCase):
 def test_chain(self):
  with tempfile.TemporaryDirectory() as d:
   root=pathlib.Path(d);p=root/v.v6.FILES['scouts'][0];p.parent.mkdir(parents=True);p.write_text('fn heavy() {\n let x = Connection::open(path);\n loop {\n query();\n }\n}\nfn run_scout_worker() {\n loop { heavy(); }\n}\n#[test]\nfn regression() {\n heavy();\n}\n')
   r=v.investigate({'results':[{'code':'SCOUT_READ_AMPLIFICATION','status':'WARN','observed':'worker: reads'}]},root,False);c=next(c for c in r['groups']['scouts']['candidates'] if c['function']=='heavy');self.assertTrue(c['entry_hint_chain']);self.assertTrue(c['repeat_hint_chain']);self.assertEqual(c['test_references'][0]['function'],'regression')
 def test_warning(self):
  with tempfile.TemporaryDirectory() as d:
   p=pathlib.Path(d)/'log';p.write_text('warning: function `foo` is never used\n --> /home/a/src/rust/strategy/src/lib.rs:12:4\n');self.assertEqual(v.warnings(p),{('src/rust/strategy/src/lib.rs','foo',12)})
 def test_empty(self):
  with tempfile.TemporaryDirectory() as d:self.assertFalse(v.investigate({'results':[]},d,False)['groups'])
 def test_ambiguous(self):
  c={'function':'a'};node={'function':'b','entry_hint':True,'repeat_hint':False,'test':False};p,t=v.chains(c,{'a':[{},{}]},{'a':[node]});self.assertTrue(p[0][0]['ambiguous_target'])
